use std::collections::HashMap;

mod byok;
pub(super) use byok::{ByokEntitlementLookup, load_byok_entitlement};
mod license;
mod license_client;
mod license_offline;
mod license_worker;
mod mutation;
mod subscription;

use affine_core::access_control::{
  AccessContext, AccessGrant, Deployment as CoreDeployment, EntitlementFact, QuotaSubject, TargetType,
  resolve_quota_subject,
};
use chrono::{DateTime, Utc};
use license::{
  RuntimeInstalledLicense, RuntimeLicenseInstallInput, RuntimeLicenseRefreshInput, installed, lock_license, verify,
};
use license_client::RuntimeLicenseChange;
pub(super) use license_worker::LicenseHealthWorker;
pub(super) use mutation::{
  EntitlementWrite, RuntimeEntitlementTarget, apply_transitions, change_invalidations, lock_sources, lock_targets,
  publish_changes, transition_before, upsert,
};
use sqlx::{Postgres, Transaction};

use super::{
  BackendRuntime, InvalidationHintV1, RuntimeError, RuntimeResult, entitlement_input_error, parse_quantity,
  parse_target_type, payment::has_paid_ai_subscription,
};
use crate::{affine_pro_public_key, license_import::normalize_license, runtime::Deployment};

pub(in crate::runtime) async fn load_decision_time(
  tx: &mut Transaction<'_, Postgres>,
  context: &'static str,
) -> RuntimeResult<DateTime<Utc>> {
  sqlx::query_scalar("SELECT clock_timestamp()")
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| RuntimeError::database(context, error))
}

pub(super) struct ChargeSubject {
  pub(super) owner_id: String,
  pub(super) subject: QuotaSubject,
  pub(super) grant: AccessGrant,
}

#[derive(sqlx::FromRow)]
struct EntitlementRow {
  source: String,
  status: String,
  plan: String,
  quantity: Option<i32>,
  starts_at: Option<DateTime<Utc>>,
  expires_at: Option<DateTime<Utc>>,
  grace_until: Option<DateTime<Utc>>,
  signed_payload: Option<Vec<u8>>,
}

async fn entitlement_rows(
  tx: &mut Transaction<'_, Postgres>,
  target_type: &str,
  target_id: &str,
) -> RuntimeResult<Vec<EntitlementRow>> {
  sqlx::query_as(
    r#"SELECT source, status, plan, quantity, starts_at, expires_at, grace_until, signed_payload FROM entitlements
       WHERE target_type=$1 AND target_id=$2
       ORDER BY updated_at DESC"#,
  )
  .bind(target_type)
  .bind(target_id)
  .fetch_all(&mut **tx)
  .await
  .map_err(|error| RuntimeError::database("load strict quota entitlement", error))
}

pub(super) async fn owner_charged_workspaces(
  tx: &mut Transaction<'_, Postgres>,
  deployment: Deployment,
  subject: &ChargeSubject,
  now: DateTime<Utc>,
) -> RuntimeResult<Vec<String>> {
  #[derive(sqlx::FromRow)]
  struct WorkspaceEntitlement {
    target_id: String,
    #[sqlx(flatten)]
    entitlement: EntitlementRow,
  }

  let owned: Vec<String> = sqlx::query_scalar(
    "SELECT workspace_id FROM workspace_members WHERE user_id=$1 AND role='owner' AND state='active'",
  )
  .bind(&subject.owner_id)
  .fetch_all(&mut **tx)
  .await
  .map_err(|error| RuntimeError::database("load owner charge workspaces", error))?;
  if owned.is_empty() {
    return Ok(owned);
  }

  let rows = sqlx::query_as::<_, WorkspaceEntitlement>(
    "SELECT target_id,source,status,plan,quantity,starts_at,expires_at,grace_until,signed_payload
     FROM entitlements WHERE target_type='workspace' AND target_id=ANY($1)
     ORDER BY target_id,updated_at DESC",
  )
  .bind(&owned)
  .fetch_all(&mut **tx)
  .await
  .map_err(|error| RuntimeError::database("load owner workspace entitlements", error))?;
  let mut by_workspace: HashMap<String, Vec<EntitlementRow>> = HashMap::new();
  for row in rows {
    by_workspace.entry(row.target_id).or_default().push(row.entitlement);
  }
  Ok(
    owned
      .into_iter()
      .filter(|id| {
        let rows = by_workspace.get(id).map_or(&[][..], Vec::as_slice);
        let grant = resolve_grant(deployment, id, rows, now, TargetType::Workspace);
        resolve_quota_subject(&grant, &subject.grant).subject == QuotaSubject::Owner
      })
      .collect(),
  )
}

fn resolve_grant(
  deployment: Deployment,
  workspace_id: &str,
  rows: &[EntitlementRow],
  now: DateTime<Utc>,
  target_type: TargetType,
) -> AccessGrant {
  let facts = rows
    .iter()
    .map(|row| EntitlementFact {
      source: &row.source,
      status: &row.status,
      plan: &row.plan,
      quantity: row.quantity,
      starts_at: row.starts_at,
      expires_at: row.expires_at,
      grace_until: row.grace_until,
      signed_payload: row.signed_payload.as_deref(),
    })
    .collect::<Vec<_>>();
  crate::license_v2::resolve_entitlements_with_v2(
    &AccessContext {
      deployment: match deployment {
        Deployment::Cloud => CoreDeployment::Cloud,
        Deployment::SelfHosted => CoreDeployment::SelfHosted,
      },
      target_type,
      workspace_id: Some(workspace_id),
      now,
      license_public_key: affine_pro_public_key(),
    },
    &facts,
  )
}

pub(in crate::runtime) async fn resolve_workspace_entitlement(
  tx: &mut Transaction<'_, Postgres>,
  deployment: Deployment,
  workspace_id: &str,
  now: DateTime<Utc>,
) -> RuntimeResult<AccessGrant> {
  let rows = entitlement_rows(tx, "workspace", workspace_id).await?;
  Ok(resolve_grant(
    deployment,
    workspace_id,
    &rows,
    now,
    TargetType::Workspace,
  ))
}

pub(super) async fn resolve_user_entitlement(
  tx: &mut Transaction<'_, Postgres>,
  deployment: Deployment,
  user_id: &str,
  workspace_id: &str,
  now: DateTime<Utc>,
) -> RuntimeResult<AccessGrant> {
  let rows = entitlement_rows(tx, "user", user_id).await?;
  Ok(resolve_grant(deployment, workspace_id, &rows, now, TargetType::User))
}

pub(super) async fn resolve_quota_charge(
  tx: &mut Transaction<'_, Postgres>,
  deployment: Deployment,
  workspace_id: &str,
  owner_id: String,
  now: DateTime<Utc>,
) -> RuntimeResult<ChargeSubject> {
  let workspace_grant = resolve_workspace_entitlement(tx, deployment, workspace_id, now).await?;
  let owner_grant = resolve_user_entitlement(tx, deployment, &owner_id, workspace_id, now).await?;
  let decision = resolve_quota_subject(&workspace_grant, &owner_grant);
  Ok(ChargeSubject {
    owner_id,
    subject: decision.subject,
    grant: decision.grant,
  })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use subscription::RuntimeAdminGrantInput;

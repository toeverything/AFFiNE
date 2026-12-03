use affine_core::access_control::{ByokAccessContext, ByokExecution, evaluate_byok_access};
use napi::Result;
use sqlx::PgPool;

use super::{
  BackendRuntime, CoreDeployment, Deployment, RuntimeError, RuntimeResult, has_paid_ai_subscription,
  load_decision_time, resolve_user_entitlement,
};

#[derive(Debug)]
#[napi_derive::napi(object)]
pub struct RuntimeByokEntitlement {
  pub server: bool,
  pub local: bool,
}

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn has_ai_entitlement_v1(&self, user_id: String) -> Result<bool> {
    if self.config()?.deployment != Deployment::Cloud {
      return Ok(false);
    }
    Ok(has_paid_ai_subscription(&self.pool().await?, &user_id).await?)
  }

  #[napi]
  pub async fn has_workspace_commercial_entitlement_v1(&self, workspace_id: String) -> Result<bool> {
    let pool = self.pool().await?;
    let mut tx = pool
      .begin()
      .await
      .map_err(|e| RuntimeError::database("begin workspace entitlement read", e))?;
    let now = load_decision_time(&mut tx, "workspace entitlement clock").await?;
    let grant = super::resolve_workspace_entitlement(&mut tx, self.config()?.deployment, &workspace_id, now).await?;
    tx.commit()
      .await
      .map_err(|e| RuntimeError::database("commit workspace entitlement read", e))?;
    Ok(grant.rights.commercial)
  }

  #[napi]
  pub async fn get_byok_entitlement_v1(
    &self,
    workspace_id: String,
    actor_id: Option<String>,
  ) -> Result<RuntimeByokEntitlement> {
    match load_byok_entitlement(
      &self.pool().await?,
      self.config()?.deployment,
      &workspace_id,
      actor_id.as_deref(),
    )
    .await?
    {
      ByokEntitlementLookup::Found(entitlement) => Ok(entitlement),
      ByokEntitlementLookup::WorkspaceMissing => Ok(RuntimeByokEntitlement {
        server: false,
        local: false,
      }),
      ByokEntitlementLookup::OwnerMissing => Err(RuntimeError::invalid_input("workspace_owner_not_found").into()),
    }
  }
}

pub(in crate::runtime::backend_runtime) enum ByokEntitlementLookup {
  Found(RuntimeByokEntitlement),
  WorkspaceMissing,
  OwnerMissing,
}

pub(in crate::runtime::backend_runtime) async fn load_byok_entitlement(
  pool: &PgPool,
  deployment: Deployment,
  workspace_id: &str,
  actor_id: Option<&str>,
) -> RuntimeResult<ByokEntitlementLookup> {
  let mut tx = pool
    .begin()
    .await
    .map_err(|e| RuntimeError::database("begin BYOK entitlement read", e))?;
  sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
    .execute(&mut *tx)
    .await
    .map_err(|e| RuntimeError::database("set BYOK snapshot", e))?;
  let owner_id = sqlx::query_scalar::<_, Option<String>>(
    "SELECT m.user_id FROM workspaces w LEFT JOIN workspace_members m ON m.workspace_id=w.id AND m.role='owner' AND \
     m.state='active' WHERE w.id=$1",
  )
  .bind(workspace_id)
  .fetch_optional(&mut *tx)
  .await
  .map_err(|e| RuntimeError::database("read BYOK workspace owner", e))?;
  let owner_id = match owner_id {
    Some(Some(owner_id)) => owner_id,
    Some(None) => return Ok(ByokEntitlementLookup::OwnerMissing),
    None => return Ok(ByokEntitlementLookup::WorkspaceMissing),
  };
  let now = load_decision_time(&mut tx, "BYOK entitlement clock").await?;
  let workspace = super::resolve_workspace_entitlement(&mut tx, deployment, workspace_id, now).await?;
  let owner = resolve_user_entitlement(&mut tx, deployment, &owner_id, workspace_id, now).await?;
  let actor = if actor_id == Some(owner_id.as_str()) {
    Some(owner.rights)
  } else if let Some(actor_id) = actor_id {
    Some(
      resolve_user_entitlement(&mut tx, deployment, actor_id, workspace_id, now)
        .await?
        .rights,
    )
  } else {
    None
  };
  let selfhost_allowed = deployment != Deployment::SelfHosted || workspace.rights.copilot_byok;
  let evaluate = |execution| {
    selfhost_allowed
      && evaluate_byok_access(
        ByokAccessContext {
          deployment: match deployment {
            Deployment::Cloud => CoreDeployment::Cloud,
            Deployment::SelfHosted => CoreDeployment::SelfHosted,
          },
          execution,
        },
        Some(workspace.rights),
        Some(owner.rights),
        actor,
      )
      .allowed
  };
  let result = RuntimeByokEntitlement {
    server: evaluate(ByokExecution::Server),
    local: evaluate(ByokExecution::Local),
  };
  tx.commit()
    .await
    .map_err(|e| RuntimeError::database("commit BYOK entitlement read", e))?;
  Ok(ByokEntitlementLookup::Found(result))
}

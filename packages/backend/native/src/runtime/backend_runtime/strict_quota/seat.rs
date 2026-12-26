use affine_core::access_control::{
  InvitationKind, InvitationRole, InvitationStatus, QuotaUsage, SeatActivationFacts, SeatActivationRequest,
  SeatAuthority, SeatDenialReason, SeatMutationIntent, SeatOperationPlan, SeatReservationKind, SeatReviewFacts,
  SeatReviewRequest, WorkspaceAction, plan_seat_activation, plan_seat_review_reservation,
};
use napi::Result;
use sqlx::{Connection, PgConnection, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::{
  super::{
    BackendRuntime, RuntimeError, RuntimeResult, napi_error, permission::PermissionAuthorizer,
    session_lock::SessionLockConnection,
  },
  invalidate_seat_usage, load_decision_time, occupied_seats, resolve_quota_charge,
};

async fn workspace_owner(tx: &mut Transaction<'_, Postgres>, workspace_id: &str) -> Result<String> {
  sqlx::query_scalar(
    "SELECT user_id FROM workspace_members WHERE workspace_id=$1 AND role='owner' AND state='active' LIMIT 1",
  )
  .bind(workspace_id)
  .fetch_one(&mut **tx)
  .await
  .map_err(|error| RuntimeError::database("find workspace seat owner", error).into())
}

pub(super) async fn lock_seat_rows(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
  user_ids: impl Iterator<Item = String>,
) -> Result<String> {
  let owner_id = workspace_owner(tx, workspace_id).await?;
  let users = user_ids.chain(std::iter::once(owner_id.clone())).collect::<Vec<_>>();
  sqlx::query("SELECT id FROM users WHERE id=ANY($1) ORDER BY id FOR NO KEY UPDATE")
    .bind(users)
    .fetch_all(&mut **tx)
    .await
    .map_err(|error| RuntimeError::database("lock workspace seat users", error))?;
  sqlx::query("SELECT id FROM workspaces WHERE id=$1 FOR NO KEY UPDATE")
    .bind(workspace_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| RuntimeError::database("lock workspace seat rows", error))?;
  if workspace_owner(tx, workspace_id).await? != owner_id {
    return Err(napi_error("seat quota subject changed"));
  }
  Ok(owner_id)
}

use crate::runtime::types::{RuntimeSeatActivationInput, RuntimeSeatReviewInput};

pub(super) fn seat_denial(reason: SeatDenialReason) -> napi::Error {
  napi_error(match reason {
    SeatDenialReason::Forbidden => "workspace_users_manage_forbidden",
    SeatDenialReason::AccountMismatch => "workspace_invitation_account_mismatch",
    SeatDenialReason::Collision => "seat target already occupies workspace",
    SeatDenialReason::InvitationNotFound => "workspace_invitation_not_found",
    SeatDenialReason::InvitationNotActivatable => "workspace_invitation_not_activatable",
    SeatDenialReason::InvalidInvitation => "workspace_invitation_invalid",
    SeatDenialReason::SeatLimitExceeded { .. } => "seat_limit",
    SeatDenialReason::ArithmeticOverflow => "seat quota arithmetic overflow",
  })
}

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn reserve_workspace_review_seat_v1(&self, input: RuntimeSeatReviewInput) -> Result<bool> {
    let pool = self.pool().await?;
    let deployment = self.config()?.deployment;
    let mut tx = pool
      .begin()
      .await
      .map_err(|error| RuntimeError::database("start strict review seat transaction", error))?;
    lock_seat_transaction(&mut tx, &input.workspace_id).await?;
    let owner_id = lock_seat_rows(
      &mut tx,
      &input.workspace_id,
      std::iter::once(input.target_user_id.clone()),
    )
    .await?;
    let open_statuses = InvitationStatus::OPEN.map(InvitationStatus::as_str);
    let occupied: bool = sqlx::query_scalar(
      r#"SELECT EXISTS(
        SELECT 1 FROM workspace_members WHERE workspace_id=$1 AND user_id=$2 AND state='active'
        UNION ALL
        SELECT 1 FROM workspace_invitations WHERE workspace_id=$1 AND invitee_user_id=$2
          AND status::text = ANY($3))"#,
    )
    .bind(&input.workspace_id)
    .bind(&input.target_user_id)
    .bind(open_statuses.as_slice())
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("check strict review seat collision", error))?;
    let now = load_decision_time(&mut tx, "load strict review seat decision clock").await?;
    let subject = resolve_quota_charge(&mut tx, deployment, &input.workspace_id, owner_id, now).await?;
    let effective_grant = crate::license_v2::clamp_selfhost_community_grant(deployment, subject.grant.clone());
    let pending_reviews: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM workspace_invitations WHERE workspace_id=$1 AND status='waiting_review'",
    )
    .bind(&input.workspace_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("count workspace invitation reviews", error))?;
    if pending_reviews >= (2 * i64::from(effective_grant.limits.seat_limit)).max(6) {
      return Ok(false);
    }
    let (status, kind, role) = match plan_seat_review_reservation(
      SeatReviewRequest {
        reservation: SeatReservationKind::ReviewLink,
        requested_seats: 1,
        collision: occupied,
        authority_allowed: true,
      },
      SeatReviewFacts {
        grant: effective_grant,
        usage: QuotaUsage {
          storage_bytes: 0,
          charged_seats: 0,
        },
      },
    ) {
      SeatOperationPlan::Mutate(SeatMutationIntent::Reserve {
        seat_delta: 0,
        status,
        kind,
        role,
      }) => (status, kind, role),
      SeatOperationPlan::Deny(reason) => return Err(seat_denial(reason)),
      SeatOperationPlan::Mutate(_) => return Err(napi_error("invalid seat review plan")),
    };
    sqlx::query(
      r#"INSERT INTO workspace_invitations
        (id,workspace_id,invitee_user_id,inviter_user_id,requested_role,status,kind,created_at,updated_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp(),clock_timestamp())"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&input.workspace_id)
    .bind(&input.target_user_id)
    .bind(&input.inviter_user_id)
    .bind(role.as_str())
    .bind(status.as_str())
    .bind(kind.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("insert strict review seat", error))?;
    tx.commit()
      .await
      .map_err(|error| RuntimeError::database("commit strict review seat", error))?;
    self
      .permission_telemetry
      .quota_guard("seat", "reserve", "allow", "review_pending");
    Ok(true)
  }

  #[napi]
  pub async fn activate_workspace_seat_v1(&self, input: RuntimeSeatActivationInput) -> Result<bool> {
    let pool = self.pool().await?;
    let authorizer = PermissionAuthorizer::with_telemetry(
      pool.clone(),
      self.config()?.deployment,
      self.permission_telemetry.clone(),
    );
    let activated = if input.require_manage_permission {
      with_seat_changes(&pool, &input.workspace_id, async |connection| {
        self
          .refresh_seat_admission_license(connection, &input.workspace_id)
          .await?;
        if self.activate_workspace_seat(connection, &input, &authorizer).await? {
          return Ok(true);
        }
        if self.sync_workspace_seats(connection, &input.workspace_id, 1).await? {
          return self.activate_workspace_seat(connection, &input, &authorizer).await;
        }
        Ok(false)
      })
      .await?
    } else {
      self
        .activate_workspace_seat(
          &mut *pool
            .acquire()
            .await
            .map_err(|error| RuntimeError::database("acquire workspace seat connection", error))?,
          &input,
          &authorizer,
        )
        .await?
    };
    if activated {
      return Ok(true);
    }
    Err(napi_error("seat_limit"))
  }

  #[napi]
  pub async fn sync_workspace_seats_after_removal_v1(&self, workspace_id: String) -> Result<()> {
    with_seat_changes(&self.pool().await?, &workspace_id, async |connection| {
      self.sync_workspace_seats(connection, &workspace_id, 0).await?;
      Ok(())
    })
    .await
  }
}

impl BackendRuntime {
  async fn activate_workspace_seat(
    &self,
    connection: &mut PgConnection,
    input: &RuntimeSeatActivationInput,
    authorizer: &PermissionAuthorizer,
  ) -> Result<bool> {
    let deployment = self.config()?.deployment;
    let mut tx = connection
      .begin()
      .await
      .map_err(|error| RuntimeError::database("start workspace seat activation", error))?;
    let owner_id = lock_seat_rows(
      &mut tx,
      &input.workspace_id,
      std::iter::once(input.target_user_id.clone()),
    )
    .await?;
    let manage_allowed = if input.require_manage_permission {
      authorizer
        .authorize_workspace_action_in(
          &mut tx,
          &input.workspace_id,
          Some(&input.actor_user_id),
          WorkspaceAction::UsersManage,
        )
        .await?
        .allowed
    } else {
      false
    };
    let invitation = sqlx::query(
      r#"SELECT id,requested_role::text AS requested_role,kind::text AS kind,status::text AS status
         FROM workspace_invitations WHERE workspace_id=$1 AND invitee_user_id=$2 FOR UPDATE"#,
    )
    .bind(&input.workspace_id)
    .bind(&input.target_user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("load strict seat activation invitation", error))?
    .ok_or_else(|| RuntimeError::invalid_input("workspace_invitation_not_found"))?;
    let status: String = Row::get(&invitation, "status");
    let now = load_decision_time(&mut tx, "load strict seat activation decision clock").await?;
    let subject = resolve_quota_charge(&mut tx, deployment, &input.workspace_id, owner_id, now).await?;
    let effective_grant = crate::license_v2::clamp_selfhost_community_grant(deployment, subject.grant.clone());
    let charged = occupied_seats(&mut *tx, &input.workspace_id).await?;
    let invitation_id: String = Row::get(&invitation, "id");
    let requested_role: String = Row::get(&invitation, "requested_role");
    let source: String = Row::get(&invitation, "kind");
    let collision: bool = sqlx::query_scalar(
      "SELECT EXISTS(SELECT 1 FROM workspace_members WHERE workspace_id=$1 AND user_id=$2 AND state='active')",
    )
    .bind(&input.workspace_id)
    .bind(&input.target_user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("check strict seat activation collision", error))?;
    let (source, requested_role) = match plan_seat_activation(
      SeatActivationRequest {
        authority: if input.require_manage_permission {
          SeatAuthority::ManageMembers {
            allowed: manage_allowed,
          }
        } else {
          SeatAuthority::SelfActivation
        },
        actor_is_target: input.actor_user_id == input.target_user_id,
      },
      SeatActivationFacts {
        grant: effective_grant,
        usage: QuotaUsage {
          storage_bytes: 0,
          charged_seats: charged,
        },
        status: Some(InvitationStatus::parse(&status)),
        kind: InvitationKind::parse(&source),
        requested_role: InvitationRole::parse(&requested_role),
        collision,
      },
    ) {
      SeatOperationPlan::Mutate(SeatMutationIntent::Activate { kind, role, .. }) => (kind, role),
      SeatOperationPlan::Deny(SeatDenialReason::SeatLimitExceeded { .. }) => {
        tx.rollback()
          .await
          .map_err(|error| RuntimeError::database("release seat activation for expansion", error))?;
        return Ok(false);
      }
      SeatOperationPlan::Deny(reason) => return Err(seat_denial(reason)),
      SeatOperationPlan::Mutate(_) => return Err(napi_error("invalid seat activation plan")),
    };
    let inserted = sqlx::query(
      "INSERT INTO workspace_members (id,workspace_id,user_id,role,state,source,created_at,updated_at) VALUES \
       ($1,$2,$3,$4,'active',$5,clock_timestamp(),clock_timestamp()) ON CONFLICT (workspace_id,user_id,state) DO \
       NOTHING",
    )
    .bind(&invitation_id)
    .bind(&input.workspace_id)
    .bind(&input.target_user_id)
    .bind(requested_role.as_str())
    .bind(source.as_str())
    .execute(&mut *tx)
    .await
    .map_err(|error| RuntimeError::database("activate strict workspace seat", error))?;
    if inserted.rows_affected() != 1 {
      return Err(napi_error("workspace_member_conflict"));
    }
    let consumed = sqlx::query("DELETE FROM workspace_invitations WHERE id=$1")
      .bind(&invitation_id)
      .execute(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("consume strict seat invitation", error))?;
    if consumed.rows_affected() != 1 {
      return Err(napi_error("workspace_invitation_changed"));
    }
    tx.commit()
      .await
      .map_err(|error| RuntimeError::database("commit strict seat activation", error))?;
    invalidate_seat_usage(self, &input.workspace_id).await;
    self
      .permission_telemetry
      .quota_guard("seat", "activate", "allow", "member_active");
    Ok(true)
  }
}

const SEAT_CHANGES_LOCK: i64 = 8302;

pub(super) async fn with_seat_changes<T>(
  pool: &PgPool,
  workspace_id: &str,
  work: impl AsyncFnOnce(&mut PgConnection) -> Result<T>,
) -> Result<T> {
  let connection = pool
    .acquire()
    .await
    .map_err(|error| RuntimeError::database("acquire workspace seat connection", error))?;
  let mut connection = SessionLockConnection::new(connection);
  sqlx::query("SELECT pg_advisory_lock(hashtextextended($1,$2))")
    .bind(workspace_id)
    .bind(SEAT_CHANGES_LOCK)
    .execute(connection.connection())
    .await
    .map_err(|error| RuntimeError::database("lock workspace seat changes", error))?;
  let result = work(connection.connection()).await;
  let _ = connection.release().await;
  result
}

pub(in crate::runtime::backend_runtime) async fn lock_seat_transaction(
  tx: &mut Transaction<'_, Postgres>,
  workspace_id: &str,
) -> RuntimeResult<()> {
  sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,$2))")
    .bind(workspace_id)
    .bind(SEAT_CHANGES_LOCK)
    .execute(&mut **tx)
    .await
    .map_err(|error| RuntimeError::database("lock workspace seat mutation", error))?;
  Ok(())
}

impl BackendRuntime {
  pub(super) async fn refresh_seat_admission_license(
    &self,
    connection: &mut PgConnection,
    workspace_id: &str,
  ) -> Result<()> {
    if self.config()?.deployment == crate::runtime::Deployment::SelfHosted {
      self
        .refresh_stale_workspace_seat_license(connection, workspace_id)
        .await?;
    }
    Ok(())
  }

  pub(super) async fn sync_workspace_seats(
    &self,
    connection: &mut PgConnection,
    workspace_id: &str,
    extra: u32,
  ) -> Result<bool> {
    match self.config()?.deployment {
      crate::runtime::Deployment::Cloud => self.sync_cloud_workspace_seats(workspace_id, extra).await,
      crate::runtime::Deployment::SelfHosted => {
        self.sync_license_workspace_seats(connection, workspace_id, extra).await
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn seat_changes_return_unlocked_connection_after_work() {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
      .max_connections(1)
      .connect(&database_url)
      .await
      .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
      .fetch_one(&pool)
      .await
      .unwrap();
    let workspace_id = Uuid::new_v4().to_string();
    for work_succeeds in [true, false] {
      let result = with_seat_changes(&pool, &workspace_id, async |connection| {
        let held: i64 =
          sqlx::query_scalar("SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND pid=pg_backend_pid()")
            .fetch_one(connection)
            .await
            .unwrap();
        assert_eq!(held, 1);
        if work_succeeds {
          Ok(())
        } else {
          Err(napi_error("seat_limit"))
        }
      })
      .await;
      assert_eq!(result.is_ok(), work_succeeds);
      let session: (i32, i64) = sqlx::query_as(
        "SELECT pg_backend_pid(), (SELECT count(*) FROM pg_locks WHERE locktype='advisory' AND pid=pg_backend_pid())",
      )
      .fetch_one(&pool)
      .await
      .unwrap();
      assert_eq!(session, (pid, 0));
    }
  }
}

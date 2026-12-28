use affine_core::access_control::{
  InvitationStatus, QuotaUsage, SeatDenialReason, SeatMutationIntent, SeatOperationPlan, SeatReservationKind,
  SeatReviewFacts, SeatReviewRequest, WorkspaceAction, plan_seat_review_reservation,
};
use napi::Result;
use sqlx::{Connection, PgConnection};
use uuid::Uuid;

use super::{
  BackendRuntime, PermissionAuthorizer, RuntimeError, invalidate_seat_usage, load_decision_time, lock_seat_rows,
  occupied_seats, resolve_quota_charge, seat::with_seat_changes, seat_denial,
};
use crate::runtime::{
  napi_error,
  types::{RuntimeSeatReservation, RuntimeSeatReservationDecision, RuntimeSeatReservationInput},
};

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn reserve_workspace_seats_v1(
    &self,
    input: RuntimeSeatReservationInput,
  ) -> Result<RuntimeSeatReservationDecision> {
    if input.targets.is_empty() || input.targets.len() > 512 {
      return Err(napi_error("invalid seat reservation targets"));
    }
    let mut emails = input
      .targets
      .iter()
      .map(|target| target.email.trim().to_ascii_lowercase())
      .collect::<Vec<_>>();
    if emails.iter().any(|email| !email.contains('@')) {
      return Err(napi_error("invalid seat reservation target"));
    }
    emails.sort();
    emails.dedup();

    let pool = self.pool().await?;
    let authorizer = PermissionAuthorizer::with_telemetry(
      pool.clone(),
      self.config()?.deployment,
      self.permission_telemetry.clone(),
    );
    with_seat_changes(&pool, &input.workspace_id, async |connection| {
      self
        .refresh_seat_admission_license(connection, &input.workspace_id)
        .await?;
      let (decision, requested) = self
        .reserve_workspace_seats(connection, &input, &emails, &authorizer)
        .await?;
      if !decision.allowed
        && self
          .sync_workspace_seats(connection, &input.workspace_id, requested)
          .await?
      {
        return self
          .reserve_workspace_seats(connection, &input, &emails, &authorizer)
          .await
          .map(|(decision, _)| decision);
      }
      Ok(decision)
    })
    .await
  }
}

impl BackendRuntime {
  pub(super) async fn reserve_workspace_seats(
    &self,
    connection: &mut PgConnection,
    input: &RuntimeSeatReservationInput,
    emails: &[String],
    authorizer: &PermissionAuthorizer,
  ) -> Result<(RuntimeSeatReservationDecision, u32)> {
    let deployment = self.config()?.deployment;
    let mut tx = connection
      .begin()
      .await
      .map_err(|error| RuntimeError::database("start workspace seat reservation", error))?;
    let mut targets = Vec::with_capacity(emails.len());
    for email in emails {
      sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,8301))")
        .bind(email)
        .execute(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("lock strict seat email", error))?;
      let user_id = if let Some(user_id) = sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE lower(email)=$1")
        .bind(email)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("resolve strict seat user", error))?
      {
        user_id
      } else {
        sqlx::query_scalar(
          r#"INSERT INTO users (id,name,email,registered,created_at)
            VALUES ($1,$2,$3,false,clock_timestamp()) RETURNING id"#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(email.split('@').next().unwrap_or("Invited user"))
        .bind(email)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| RuntimeError::database("insert strict seat user", error))?
      };
      targets.push((email, user_id));
    }
    let owner_id = lock_seat_rows(
      &mut tx,
      &input.workspace_id,
      targets.iter().map(|(_, user_id)| user_id.clone()),
    )
    .await?;
    let manage_allowed = authorizer
      .authorize_workspace_action_in(
        &mut tx,
        &input.workspace_id,
        Some(&input.actor_user_id),
        WorkspaceAction::UsersManage,
      )
      .await?
      .allowed;
    let now = load_decision_time(&mut tx, "load strict seat decision clock").await?;
    let subject = resolve_quota_charge(&mut tx, deployment, &input.workspace_id, owner_id, now).await?;
    let effective_grant = crate::license_v2::clamp_selfhost_community_grant(deployment, subject.grant.clone());
    let effective_seat_limit = effective_grant.limits.seat_limit;
    let current = occupied_seats(&mut *tx, &input.workspace_id).await?;
    let open_statuses = InvitationStatus::OPEN.map(InvitationStatus::as_str);
    let mut eligible = Vec::with_capacity(targets.len());
    for (email, user_id) in targets {
      let occupied: bool = sqlx::query_scalar(
        "SELECT EXISTS(
          SELECT 1 FROM workspace_members WHERE workspace_id=$1 AND user_id=$2 AND state='active'
          UNION ALL
          SELECT 1 FROM workspace_invitations WHERE workspace_id=$1
            AND (invitee_user_id=$2 OR normalized_email=$3) AND status=ANY($4))",
      )
      .bind(&input.workspace_id)
      .bind(&user_id)
      .bind(email)
      .bind(open_statuses.as_slice())
      .fetch_one(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("check workspace seat reservation target", error))?;
      if !occupied {
        eligible.push((email, user_id));
      }
    }
    let requested = eligible.len() as u32;
    let (status, kind, role) = match plan_seat_review_reservation(
      SeatReviewRequest {
        reservation: SeatReservationKind::EmailInvite,
        requested_seats: i64::from(requested),
        collision: false,
        authority_allowed: manage_allowed,
      },
      SeatReviewFacts {
        grant: effective_grant,
        usage: QuotaUsage {
          storage_bytes: 0,
          charged_seats: current,
        },
      },
    ) {
      SeatOperationPlan::Mutate(SeatMutationIntent::Reserve {
        seat_delta,
        status,
        kind,
        role,
      }) if seat_delta == i64::from(requested) => (status, kind, role),
      SeatOperationPlan::Deny(SeatDenialReason::SeatLimitExceeded { .. }) => {
        self
          .permission_telemetry
          .quota_guard("seat", "reserve", "deny", "seat_limit");
        tx.rollback()
          .await
          .map_err(|error| RuntimeError::database("release seat reservation for expansion", error))?;
        return Ok((
          RuntimeSeatReservationDecision {
            allowed: false,
            reason: Some("seat_limit".to_string()),
            limit: effective_seat_limit,
            current: i32::try_from(current).unwrap_or(i32::MAX),
            reservations: Vec::new(),
          },
          requested,
        ));
      }
      SeatOperationPlan::Deny(reason) => return Err(seat_denial(reason)),
      SeatOperationPlan::Mutate(_) => return Err(napi_error("invalid seat reservation plan")),
    };

    let mut reservations = Vec::with_capacity(eligible.len());
    for (email, user_id) in eligible {
      let invitation_id = Uuid::new_v4().to_string();
      sqlx::query(
        r#"INSERT INTO workspace_invitations
          (id,workspace_id,invitee_user_id,normalized_email,inviter_user_id,requested_role,status,kind,created_at,updated_at)
          VALUES ($1,$2,$3,$4,$5,$6,$7,$8,clock_timestamp(),clock_timestamp())"#,
      )
      .bind(&invitation_id)
      .bind(&input.workspace_id)
      .bind(&user_id)
      .bind(email)
      .bind(&input.actor_user_id)
      .bind(role.as_str())
      .bind(status.as_str())
      .bind(kind.as_str())
      .execute(&mut *tx)
      .await
      .map_err(|error| RuntimeError::database("insert strict seat reservation", error))?;
      reservations.push(RuntimeSeatReservation {
        invitation_id,
        user_id,
        email: email.clone(),
        status: status.as_str().into(),
      });
    }
    tx.commit()
      .await
      .map_err(|error| RuntimeError::database("commit strict seat reservation", error))?;
    invalidate_seat_usage(self, &input.workspace_id).await;
    self
      .permission_telemetry
      .quota_guard("seat", "reserve", "allow", "charged_pending");
    Ok((
      RuntimeSeatReservationDecision {
        allowed: true,
        reason: None,
        limit: effective_seat_limit,
        current: i32::try_from(current).unwrap_or(i32::MAX),
        reservations,
      },
      requested,
    ))
  }
}

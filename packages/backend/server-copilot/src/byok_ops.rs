use std::collections::{HashMap, HashSet};

use affine_core::access_control::{ByokAccessContext, ByokExecution, Rights as CoreRights, evaluate_byok_access};
use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use server_db::WorkloadTier;
use server_domain::acl::load_workspace_docs_access_in;
use sqlx::Row;
use zeroize::Zeroizing;

use super::{
  CopilotRuntime, ProfileRow, decrypt_secret, definition_from_dto, execute_probe, parse_definition, require_non_empty,
  server_aad, validate_byok_profile, validation_to_json,
};
use server_spi::{
  ByokProbeResultDto, ByokProfileDto, ByokUsagePointDto, ByokValidationDto, ProbeByokDraftSpiInput,
  ProbeByokProfileSpiInput, ReorderByokProfilesSpiInput,
};
use server_types::{DeploymentMode, DomainError, Rights};

fn to_core_rights(r: Rights) -> CoreRights {
  CoreRights {
    commercial: r.commercial,
    copilot_byok: r.copilot_byok,
    unlimited_copilot: r.unlimited_copilot,
  }
}

impl CopilotRuntime {
  pub async fn check_byok_execution(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace_id: &str,
    user_id: &str,
    local: bool,
    now: DateTime<Utc>,
  ) -> Result<(), DomainError> {
    let mut grant = self.quota_gate().resolve_workspace_grant(tx, workspace_id, now).await?;
    if self.deployment() == DeploymentMode::Cloud {
      grant = self.quota_gate().resolve_user_grant(tx, user_id, now).await?;
      let (server_allowed, local_allowed) = self
        .evaluate_byok_entitlements_in_tx(tx, workspace_id, Some(user_id), now)
        .await?;
      grant.rights.copilot_byok = if local { local_allowed } else { server_allowed };
    }
    self.policy().check_copilot_allowed(&grant, true).await
  }

  pub(super) async fn assert_workspace_byok_permission(
    &self,
    workspace_id: &str,
    actor_user_id: &str,
    require_copilot: bool,
    now: DateTime<Utc>,
  ) -> Result<(), DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin BYOK ACL check: {err}")))?;
    let snapshot = match load_workspace_docs_access_in(
      tiered.tx_mut(),
      self.quota_gate(),
      workspace_id,
      Some(actor_user_id),
      &[],
      now,
    )
    .await
    {
      Ok(s) => s,
      Err(DomainError::NotFound(_)) => {
        return Err(DomainError::Forbidden(format!("space_access_denied:{workspace_id}")));
      }
      Err(err) => return Err(err),
    };
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit BYOK ACL check: {err}")))?;

    let allowed =
      snapshot.workspace_permissions.settings_update && (!require_copilot || snapshot.workspace_permissions.copilot);
    if !allowed {
      return Err(DomainError::Forbidden(format!("space_access_denied:{workspace_id}")));
    }
    Ok(())
  }

  pub(super) async fn evaluate_byok_entitlements(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    now: DateTime<Utc>,
  ) -> Result<(bool, bool), DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin BYOK entitlement read: {err}")))?;
    let res = self
      .evaluate_byok_entitlements_in_tx(tiered.tx_mut(), workspace_id, actor_user_id, now)
      .await?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit BYOK entitlement read: {err}")))?;
    Ok(res)
  }

  pub async fn evaluate_byok_entitlements_in_tx(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    now: DateTime<Utc>,
  ) -> Result<(bool, bool), DomainError> {
    let owner_row = sqlx::query(
      "SELECT m.user_id FROM workspaces w \
       LEFT JOIN workspace_members m ON m.workspace_id = w.id AND m.role = 'owner' AND m.state = 'active' \
       WHERE w.id = $1 LIMIT 1",
    )
    .bind(workspace_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| DomainError::Internal(format!("read BYOK workspace owner: {err}")))?;

    let Some(row) = owner_row else {
      return Ok((false, false));
    };
    let owner_id: String = row
      .get::<Option<String>, _>("user_id")
      .ok_or_else(|| DomainError::Internal(format!("space_owner_not_found:{workspace_id}")))?;

    let ws_grant = self
      .quota_gate()
      .resolve_workspace_byok_grant(tx, workspace_id, now)
      .await?;
    let owner_grant = self.quota_gate().resolve_user_grant(tx, &owner_id, now).await?;
    let actor_rights = match actor_user_id {
      Some(uid) if uid == owner_id => Some(to_core_rights(owner_grant.rights)),
      Some(uid) => Some(to_core_rights(
        self.quota_gate().resolve_user_grant(tx, uid, now).await?.rights,
      )),
      None => None,
    };

    let deployment = match self.deployment() {
      DeploymentMode::Selfhosted => affine_core::access_control::Deployment::SelfHosted,
      DeploymentMode::Cloud => affine_core::access_control::Deployment::Cloud,
    };
    let ws_rights = Some(to_core_rights(ws_grant.rights));
    let owner_rights = Some(to_core_rights(owner_grant.rights));
    let server = evaluate_byok_access(
      ByokAccessContext {
        deployment,
        execution: ByokExecution::Server,
      },
      ws_rights,
      owner_rights,
      actor_rights,
    )
    .allowed;
    let local = evaluate_byok_access(
      ByokAccessContext {
        deployment,
        execution: ByokExecution::Local,
      },
      ws_rights,
      owner_rights,
      actor_rights,
    )
    .allowed;
    Ok((server, local))
  }

  pub async fn has_server_byok_execution_entitlement_in_tx(
    &self,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    now: DateTime<Utc>,
  ) -> bool {
    if self.deployment() == DeploymentMode::Cloud {
      self
        .evaluate_byok_entitlements_in_tx(tx, workspace_id, actor_user_id, now)
        .await
        .map(|(server, _)| server)
        .unwrap_or(false)
    } else {
      match self.quota_gate().resolve_workspace_grant(tx, workspace_id, now).await {
        Ok(grant) => self.policy().check_copilot_allowed(&grant, true).await.is_ok(),
        Err(_) => false,
      }
    }
  }

  pub async fn has_server_byok_execution_entitlement(
    &self,
    workspace_id: &str,
    actor_user_id: Option<&str>,
    now: DateTime<Utc>,
  ) -> bool {
    let Ok(db) = self.db() else {
      return false;
    };
    let Ok(mut tiered) = db.begin_tiered(WorkloadTier::InteractiveRead).await else {
      return false;
    };
    let entitled = self
      .has_server_byok_execution_entitlement_in_tx(tiered.tx_mut(), workspace_id, actor_user_id, now)
      .await;
    let _ = tiered.rollback().await;
    entitled
  }

  /// Pool-safe profile probe: releases DB connection before outbound HTTP I/O,
  /// then persists validation with optimistic CAS on `(revision, credential_generation)`.
  pub(super) async fn probe_byok_profile(
    &self,
    input: ProbeByokProfileSpiInput,
  ) -> Result<ByokProbeResultDto, DomainError> {
    let profile = {
      let mut read_tx = self
        .db()?
        .begin_tiered(WorkloadTier::InteractiveRead)
        .await
        .map_err(|err| DomainError::Internal(format!("begin read BYOK profile for probe: {err}")))?;
      let row = sqlx::query_as::<_, ProfileRow>(
        "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
                definition, sort_order, enabled, revision, credential_generation, validation \
         FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2",
      )
      .bind(&input.workspace_id)
      .bind(&input.profile_id)
      .fetch_optional(&mut **read_tx.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("read BYOK profile for probe: {err}")))?
      .ok_or_else(|| DomainError::NotFound("BYOK profile not found".to_string()))?;
      read_tx
        .commit()
        .await
        .map_err(|err| DomainError::Internal(format!("commit read BYOK profile for probe: {err}")))?;
      row
    };

    let definition = parse_definition(profile.definition)?;
    let cipher = self.byok_cipher()?;
    let aad = server_aad(
      &profile.workspace_id,
      &profile.id,
      &profile.provider,
      definition.endpoint_identity(),
    );
    let plaintext = decrypt_secret(&cipher, &profile.encrypted_api_key, &aad)?;
    let credential = Zeroizing::new(
      String::from_utf8(plaintext).map_err(|_| DomainError::Internal("invalid UTF-8 BYOK credential".to_string()))?,
    );

    let byok_policy = self.effective_byok_policy().await?;
    let mut result = execute_probe(&profile.provider, &definition, credential, &byok_policy, input.checks).await?;

    let validation_json = validation_to_json(&ByokValidationDto {
      definition_fingerprint: result.definition_fingerprint.clone(),
      credential_generation: i64::from(profile.credential_generation),
      connection: result.connection.clone(),
      models: result.models.clone(),
    });

    let mut write_tx = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin write BYOK probe validation: {err}")))?;
    let updated = sqlx::query(
      "UPDATE ai_workspace_byok_configs SET validation = $3 \
       WHERE workspace_id = $1 AND id = $2 AND revision = $4 AND credential_generation = $5",
    )
    .bind(&input.workspace_id)
    .bind(&input.profile_id)
    .bind(&validation_json)
    .bind(profile.revision)
    .bind(profile.credential_generation)
    .execute(&mut **write_tx.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("record BYOK probe validation: {err}")))?
    .rows_affected();
    write_tx
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit write BYOK probe validation: {err}")))?;
    result.stale = updated != 1;
    Ok(result)
  }

  /// Pool-safe draft probe: releases any DB connection before outbound HTTP I/O.
  pub async fn probe_byok_draft(&self, input: ProbeByokDraftSpiInput) -> Result<ByokProbeResultDto, DomainError> {
    super::byok_profiles::validate_byok_text_bounds(None, None, input.credential.as_deref())?;
    let mut definition = definition_from_dto(input.definition)?;
    validate_byok_profile(&input.provider, &mut definition)?;
    let credential = match (input.credential, input.profile_id, input.expected_revision) {
      (Some(cred), None, None) => {
        require_non_empty(&cred, "credential")?;
        Zeroizing::new(cred)
      }
      (None, Some(profile_id), Some(expected_rev)) => {
        require_non_empty(&profile_id, "profileId")?;
        let profile = {
          let mut read_tx = self
            .db()?
            .begin_tiered(WorkloadTier::InteractiveRead)
            .await
            .map_err(|err| DomainError::Internal(format!("begin read BYOK draft profile: {err}")))?;
          let row = sqlx::query_as::<_, ProfileRow>(
            "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
                    definition, sort_order, enabled, revision, credential_generation, validation \
             FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2",
          )
          .bind(&input.workspace_id)
          .bind(&profile_id)
          .fetch_optional(&mut **read_tx.tx_mut())
          .await
          .map_err(|err| DomainError::Internal(format!("read BYOK draft profile: {err}")))?
          .ok_or_else(|| DomainError::NotFound("BYOK profile not found".to_string()))?;
          read_tx
            .commit()
            .await
            .map_err(|err| DomainError::Internal(format!("commit read BYOK draft profile: {err}")))?;
          row
        };
        if profile.provider != input.provider || i64::from(profile.revision) != expected_rev {
          return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
        }
        let stored_def = parse_definition(profile.definition)?;
        if stored_def.endpoint.endpoint_identity() != definition.endpoint.endpoint_identity() {
          return Err(DomainError::Validation(
            "credential is required when changing BYOK endpoint".to_string(),
          ));
        }
        let cipher = self.byok_cipher()?;
        let aad = server_aad(
          &profile.workspace_id,
          &profile.id,
          &profile.provider,
          stored_def.endpoint_identity(),
        );
        let plaintext = decrypt_secret(&cipher, &profile.encrypted_api_key, &aad)?;
        Zeroizing::new(
          String::from_utf8(plaintext)
            .map_err(|_| DomainError::Internal("invalid UTF-8 BYOK credential".to_string()))?,
        )
      }
      _ => {
        return Err(DomainError::Validation(
          "draft probe requires either credential or stored profile revision".to_string(),
        ));
      }
    };
    let byok_policy = self.effective_byok_policy().await?;
    execute_probe(&input.provider, &definition, credential, &byok_policy, input.checks).await
  }

  pub(super) async fn reorder_byok_profiles(
    &self,
    input: ReorderByokProfilesSpiInput,
  ) -> Result<Vec<ByokProfileDto>, DomainError> {
    require_non_empty(&input.workspace_id, "workspaceId")?;
    require_non_empty(&input.actor_user_id, "actorUserId")?;
    if input.profiles.len() > super::byok_profiles::MAX_BYOK_PROFILES_PER_WORKSPACE as usize {
      return Err(DomainError::Validation("too many BYOK profiles".to_string()));
    }
    let unique: HashSet<&str> = input.profiles.iter().map(|p| p.profile_id.as_str()).collect();
    if unique.len() != input.profiles.len() {
      return Err(DomainError::Validation("duplicate BYOK profile id".to_string()));
    }

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin reorder BYOK profiles: {err}")))?;
    let lock_key = format!("byok-profiles:{}", input.workspace_id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(&lock_key)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("lock BYOK reorder: {err}")))?;
    let current: Vec<(String, i32)> = sqlx::query_as(
      "SELECT id, revision FROM ai_workspace_byok_configs WHERE workspace_id = $1 ORDER BY sort_order, created_at",
    )
    .bind(&input.workspace_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read BYOK profiles for reorder: {err}")))?;
    let current_set: HashSet<&str> = current.iter().map(|(id, _)| id.as_str()).collect();
    if current_set != unique {
      return Err(DomainError::Validation(
        "BYOK profile order must contain every server profile".to_string(),
      ));
    }
    let revisions: HashMap<String, i32> = current.into_iter().collect();
    if input
      .profiles
      .iter()
      .any(|p| revisions.get(&p.profile_id).map(|r| i64::from(*r)) != Some(p.expected_revision))
    {
      return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
    }
    for (idx, p) in input.profiles.iter().enumerate() {
      let expected_rev = i32::try_from(p.expected_revision).unwrap_or(-1);
      let updated = sqlx::query(
        "UPDATE ai_workspace_byok_configs \
         SET sort_order = $3, revision = revision + 1, updated_by = $4, updated_at = CURRENT_TIMESTAMP \
         WHERE workspace_id = $1 AND id = $2 AND revision = $5",
      )
      .bind(&input.workspace_id)
      .bind(&p.profile_id)
      .bind(idx as i32)
      .bind(&input.actor_user_id)
      .bind(expected_rev)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("update BYOK profile sort_order: {err}")))?
      .rows_affected();
      if updated != 1 {
        return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
      }
    }
    let rows = sqlx::query_as::<_, ProfileRow>(
      "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
              definition, sort_order, enabled, revision, credential_generation, validation \
       FROM ai_workspace_byok_configs WHERE workspace_id = $1 ORDER BY sort_order, created_at",
    )
    .bind(&input.workspace_id)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("read reordered BYOK profiles: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit reorder BYOK profiles: {e}")))?;
    self.notify_profiles_changed(&input.workspace_id).await;
    rows.into_iter().map(super::byok_profiles::row_to_profile_dto).collect()
  }

  pub(super) async fn aggregate_byok_usage(
    &self,
    workspace_id: &str,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
  ) -> Result<Vec<ByokUsagePointDto>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|err| DomainError::Internal(format!("begin BYOK usage read: {err}")))?;
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
      "SELECT \
         to_char(date_trunc('day', created_at AT TIME ZONE 'UTC'), 'YYYY-MM-DD') AS day, \
         feature_kind, \
         COALESCE(SUM(total_tokens), 0)::bigint AS total_tokens \
       FROM ai_usage_events \
       WHERE workspace_id = $1 \
         AND provider_source IN ('byok_server', 'byok_local') \
         AND created_at >= $2 \
         AND created_at < $3 \
       GROUP BY 1, 2 \
       ORDER BY 1 ASC, 2 ASC",
    )
    .bind(workspace_id)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("aggregate BYOK usage: {err}")))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit BYOK usage read: {err}")))?;

    rows
      .into_iter()
      .map(|(day, feature_kind, total_tokens)| {
        let naive = NaiveDate::parse_from_str(&day, "%Y-%m-%d")
          .map_err(|err| DomainError::Internal(format!("parse BYOK usage day {day}: {err}")))?
          .and_hms_opt(0, 0, 0)
          .ok_or_else(|| DomainError::Internal("invalid BYOK usage timestamp".to_string()))?;
        Ok(ByokUsagePointDto {
          date: Utc.from_utc_datetime(&naive),
          feature_kind,
          total_tokens,
        })
      })
      .collect()
  }
}

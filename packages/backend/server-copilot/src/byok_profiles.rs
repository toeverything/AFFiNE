use server_db::WorkloadTier;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
  ByokProfileDefinition, CopilotRuntime, decrypt_secret, definition_from_dto, definition_to_dto, encrypt_secret,
  reconcile_validation, server_aad, validate_byok_profile, validation_from_json, validation_to_json,
};
use server_spi::{
  ByokProfileDto, ByokValidationDto, CreateByokProfileSpiInput, ReplaceByokProfileSpiInput,
  RotateByokCredentialSpiInput,
};
use server_types::DomainError;

#[derive(FromRow)]
pub(super) struct ProfileRow {
  pub(super) id: String,
  pub(super) workspace_id: String,
  pub(super) provider: String,
  pub(super) name: String,
  pub(super) description: Option<String>,
  pub(super) encrypted_api_key: String,
  pub(super) definition: serde_json::Value,
  pub(super) sort_order: i32,
  pub(super) enabled: bool,
  pub(super) revision: i32,
  pub(super) credential_generation: i32,
  pub(super) validation: Option<serde_json::Value>,
}

pub(super) const MAX_BYOK_PROFILES_PER_WORKSPACE: i64 = 32;
const MAX_BYOK_NAME_LEN: usize = 128;
const MAX_BYOK_DESCRIPTION_LEN: usize = 2048;
const MAX_BYOK_CREDENTIAL_LEN: usize = 8192;

pub(super) fn require_non_empty(value: &str, field: &'static str) -> Result<(), DomainError> {
  if value.trim().is_empty() {
    Err(DomainError::Validation(format!("{field} is required")))
  } else {
    Ok(())
  }
}

pub(super) fn validate_byok_text_bounds(
  name: Option<&str>,
  description: Option<&str>,
  credential: Option<&str>,
) -> Result<(), DomainError> {
  if name.is_some_and(|v| v.len() > MAX_BYOK_NAME_LEN) {
    return Err(DomainError::Validation("BYOK profile name is too long".to_string()));
  }
  if description.is_some_and(|v| v.len() > MAX_BYOK_DESCRIPTION_LEN) {
    return Err(DomainError::Validation(
      "BYOK profile description is too long".to_string(),
    ));
  }
  if credential.is_some_and(|v| v.len() > MAX_BYOK_CREDENTIAL_LEN) {
    return Err(DomainError::Validation("BYOK credential is too long".to_string()));
  }
  Ok(())
}

pub(super) fn parse_definition(value: serde_json::Value) -> Result<ByokProfileDefinition, DomainError> {
  serde_json::from_value(value).map_err(|err| DomainError::Internal(format!("invalid stored BYOK definition: {err}")))
}

fn parse_validation(value: Option<serde_json::Value>) -> Result<Option<ByokValidationDto>, DomainError> {
  value.as_ref().map(validation_from_json).transpose()
}

pub(super) fn row_to_profile_dto(row: ProfileRow) -> Result<ByokProfileDto, DomainError> {
  let definition = parse_definition(row.definition)?;
  let validation = parse_validation(row.validation)?;
  Ok(ByokProfileDto {
    profile_id: row.id,
    workspace_id: row.workspace_id,
    provider: row.provider,
    name: row.name,
    description: row.description,
    definition: definition_to_dto(&definition),
    enabled: row.enabled,
    sort_order: i64::from(row.sort_order),
    revision: i64::from(row.revision),
    validation,
  })
}

const PROFILE_COLUMNS: &str = "id, workspace_id, provider, name, description, encrypted_api_key, \
  definition, sort_order, enabled, revision, credential_generation, validation";

fn db_err(ctx: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
  move |err| DomainError::Internal(format!("{ctx}: {err}"))
}

impl CopilotRuntime {
  pub(super) async fn notify_profiles_changed(&self, workspace_id: &str) {
    if let Some(retrieval) = &self.hooks.retrieval {
      retrieval.profiles_changed(self, workspace_id).await;
    }
  }

  pub(super) async fn list_byok_profiles(&self, workspace_id: &str) -> Result<Vec<ByokProfileDto>, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveRead)
      .await
      .map_err(|e| DomainError::Internal(format!("begin list BYOK profiles: {e}")))?;
    let sql = format!(
      "SELECT {PROFILE_COLUMNS} FROM ai_workspace_byok_configs WHERE workspace_id = $1 ORDER BY sort_order ASC, created_at ASC"
    );
    let rows = sqlx::query_as::<_, ProfileRow>(&sql)
      .bind(workspace_id)
      .fetch_all(&mut **tiered.tx_mut())
      .await
      .map_err(db_err("list BYOK profiles"))?;
    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit list BYOK profiles: {e}")))?;
    rows.into_iter().map(row_to_profile_dto).collect()
  }

  pub async fn create_byok_profile(&self, input: CreateByokProfileSpiInput) -> Result<ByokProfileDto, DomainError> {
    require_non_empty(&input.workspace_id, "workspaceId")?;
    require_non_empty(&input.name, "name")?;
    require_non_empty(&input.credential, "credential")?;
    require_non_empty(&input.actor_user_id, "actorUserId")?;
    validate_byok_text_bounds(Some(&input.name), input.description.as_deref(), Some(&input.credential))?;
    let mut definition = definition_from_dto(input.definition)?;
    validate_byok_profile(&input.provider, &mut definition)?;
    let byok_policy = self.effective_byok_policy().await?;
    byok_policy
      .admit_for_save(&input.provider, &definition.endpoint)
      .await?;

    let profile_id = Uuid::new_v4().to_string();
    let cipher = self.byok_cipher()?;
    let aad = server_aad(
      &input.workspace_id,
      &profile_id,
      &input.provider,
      definition.endpoint_identity(),
    );
    let encrypted = encrypt_secret(&cipher, input.credential.as_bytes(), &aad)?;
    let def_json = serde_json::to_value(&definition)
      .map_err(|err| DomainError::Internal(format!("serialize BYOK definition: {err}")))?;

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin create BYOK profile: {err}")))?;
    let lock_key = format!("byok-profiles:{}", input.workspace_id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
      .bind(&lock_key)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("lock BYOK profile order: {err}")))?;
    let profile_count: i64 =
      sqlx::query_scalar("SELECT COUNT(*)::bigint FROM ai_workspace_byok_configs WHERE workspace_id = $1")
        .bind(&input.workspace_id)
        .fetch_one(&mut **tiered.tx_mut())
        .await
        .map_err(|err| DomainError::Internal(format!("count BYOK profiles: {err}")))?;
    if profile_count >= MAX_BYOK_PROFILES_PER_WORKSPACE {
      return Err(DomainError::Validation("too many BYOK profiles".to_string()));
    }
    let sort_order: i32 = sqlx::query_scalar(
      "SELECT COALESCE(MAX(sort_order) + 1, 0)::int FROM ai_workspace_byok_configs WHERE workspace_id = $1",
    )
    .bind(&input.workspace_id)
    .fetch_one(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("resolve BYOK profile sort_order: {err}")))?;
    let row = sqlx::query_as::<_, ProfileRow>(
      "INSERT INTO ai_workspace_byok_configs \
         (id, workspace_id, provider, name, description, encrypted_api_key, definition, \
          sort_order, enabled, created_by, updated_by, created_at, updated_at) \
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP) \
       ON CONFLICT (workspace_id, provider, name) DO NOTHING \
       RETURNING id, workspace_id, provider, name, description, encrypted_api_key, \
                 definition, sort_order, enabled, revision, credential_generation, validation",
    )
    .bind(&profile_id)
    .bind(&input.workspace_id)
    .bind(&input.provider)
    .bind(&input.name)
    .bind(&input.description)
    .bind(&encrypted)
    .bind(&def_json)
    .bind(sort_order)
    .bind(input.enabled)
    .bind(&input.actor_user_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("insert BYOK profile: {err}")))?
    .ok_or_else(|| DomainError::Conflict("BYOK profile name already exists".to_string()))?;
    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit create BYOK profile: {e}")))?;
    self.notify_profiles_changed(&input.workspace_id).await;
    row_to_profile_dto(row)
  }

  pub async fn replace_byok_profile(&self, input: ReplaceByokProfileSpiInput) -> Result<ByokProfileDto, DomainError> {
    require_non_empty(&input.workspace_id, "workspaceId")?;
    require_non_empty(&input.name, "name")?;
    require_non_empty(&input.actor_user_id, "actorUserId")?;
    if let Some(cred) = input.credential.as_deref() {
      require_non_empty(cred, "credential")?;
    }
    validate_byok_text_bounds(
      Some(&input.name),
      input.description.as_deref(),
      input.credential.as_deref(),
    )?;
    let expected_revision = i32::try_from(input.expected_revision)
      .ok()
      .filter(|r| *r >= 1)
      .ok_or_else(|| DomainError::Validation("expectedRevision is required".to_string()))?;

    let (provider, current_rev): (String, i32) = {
      let mut read_tx = self
        .db()?
        .begin_tiered(WorkloadTier::InteractiveRead)
        .await
        .map_err(|err| DomainError::Internal(format!("begin BYOK replace admission: {err}")))?;
      let found: Option<(String, i32)> =
        sqlx::query_as("SELECT provider, revision FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2")
          .bind(&input.workspace_id)
          .bind(&input.profile_id)
          .fetch_optional(&mut **read_tx.tx_mut())
          .await
          .map_err(|err| DomainError::Internal(format!("read BYOK replace admission: {err}")))?;
      let _ = read_tx.commit().await;
      found.ok_or_else(|| DomainError::NotFound("BYOK profile not found".to_string()))?
    };
    if current_rev != expected_revision {
      return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
    }

    let mut definition = definition_from_dto(input.definition)?;
    validate_byok_profile(&provider, &mut definition)?;
    let byok_policy = self.effective_byok_policy().await?;
    byok_policy.admit_for_save(&provider, &definition.endpoint).await?;

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin replace BYOK profile: {err}")))?;
    let old = sqlx::query_as::<_, ProfileRow>(
      "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
              definition, sort_order, enabled, revision, credential_generation, validation \
       FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(&input.workspace_id)
    .bind(&input.profile_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("lock BYOK profile: {err}")))?
    .ok_or_else(|| DomainError::NotFound("BYOK profile not found".to_string()))?;
    if old.revision != expected_revision {
      return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
    }

    let old_definition = parse_definition(old.definition.clone())?;
    let endpoint_changed = old_definition.endpoint.endpoint_identity() != definition.endpoint.endpoint_identity();
    if endpoint_changed && input.credential.is_none() {
      return Err(DomainError::Validation(
        "credential is required when changing BYOK endpoint".to_string(),
      ));
    }
    let cipher = self.byok_cipher()?;
    let credential_changed = input.credential.is_some();
    let plaintext = if let Some(cred) = input.credential {
      Zeroizing::new(cred.into_bytes())
    } else {
      let old_aad = server_aad(
        &old.workspace_id,
        &old.id,
        &old.provider,
        old_definition.endpoint_identity(),
      );
      Zeroizing::new(decrypt_secret(&cipher, &old.encrypted_api_key, &old_aad)?)
    };
    let new_aad = server_aad(
      &old.workspace_id,
      &old.id,
      &old.provider,
      definition.endpoint_identity(),
    );
    let encrypted = encrypt_secret(&cipher, plaintext.as_slice(), &new_aad)?;
    let def_json = serde_json::to_value(&definition)
      .map_err(|err| DomainError::Internal(format!("serialize BYOK definition: {err}")))?;
    let cred_gen = old.credential_generation + i32::from(credential_changed);
    let validation_json = reconcile_validation(
      parse_validation(old.validation)?,
      &old_definition,
      &definition,
      i64::from(cred_gen),
      credential_changed,
    )
    .map(|v| validation_to_json(&v));

    let row = sqlx::query_as::<_, ProfileRow>(
      "UPDATE ai_workspace_byok_configs \
       SET name = $3, description = $4, definition = $5, encrypted_api_key = $6, \
           enabled = $7, credential_generation = $8, validation = $9, \
           revision = revision + 1, updated_by = $10, updated_at = CURRENT_TIMESTAMP \
       WHERE workspace_id = $1 AND id = $2 AND revision = $11 \
       RETURNING id, workspace_id, provider, name, description, encrypted_api_key, \
                 definition, sort_order, enabled, revision, credential_generation, validation",
    )
    .bind(&input.workspace_id)
    .bind(&input.profile_id)
    .bind(&input.name)
    .bind(&input.description)
    .bind(&def_json)
    .bind(&encrypted)
    .bind(input.enabled)
    .bind(cred_gen)
    .bind(&validation_json)
    .bind(&input.actor_user_id)
    .bind(expected_revision)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| match &err {
      sqlx::Error::Database(db_err) if db_err.code().as_deref() == Some("23505") => {
        DomainError::Conflict("BYOK profile name already exists".to_string())
      }
      _ => DomainError::Internal(format!("update BYOK profile: {err}")),
    })?
    .ok_or_else(|| DomainError::Conflict("byok_revision_conflict".to_string()))?;
    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit replace BYOK profile: {e}")))?;
    self.notify_profiles_changed(&input.workspace_id).await;
    row_to_profile_dto(row)
  }

  pub(super) async fn rotate_byok_credential(
    &self,
    input: RotateByokCredentialSpiInput,
  ) -> Result<ByokProfileDto, DomainError> {
    require_non_empty(&input.credential, "credential")?;
    require_non_empty(&input.actor_user_id, "actorUserId")?;
    validate_byok_text_bounds(None, None, Some(&input.credential))?;
    let expected_revision = i32::try_from(input.expected_revision)
      .ok()
      .filter(|r| *r >= 1)
      .ok_or_else(|| DomainError::Validation("expectedRevision is required".to_string()))?;

    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin rotate BYOK credential: {err}")))?;
    let profile = sqlx::query_as::<_, ProfileRow>(
      "SELECT id, workspace_id, provider, name, description, encrypted_api_key, \
              definition, sort_order, enabled, revision, credential_generation, validation \
       FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(&input.workspace_id)
    .bind(&input.profile_id)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("lock BYOK profile for rotate: {err}")))?
    .ok_or_else(|| DomainError::NotFound("BYOK profile not found".to_string()))?;
    if profile.revision != expected_revision {
      return Err(DomainError::Conflict("byok_revision_conflict".to_string()));
    }
    let definition = parse_definition(profile.definition.clone())?;
    let cipher = self.byok_cipher()?;
    let aad = server_aad(
      &profile.workspace_id,
      &profile.id,
      &profile.provider,
      definition.endpoint_identity(),
    );
    let encrypted = encrypt_secret(&cipher, input.credential.as_bytes(), &aad)?;
    let row = sqlx::query_as::<_, ProfileRow>(
      "UPDATE ai_workspace_byok_configs \
       SET encrypted_api_key = $3, credential_generation = credential_generation + 1, \
           validation = NULL, revision = revision + 1, updated_by = $4, updated_at = CURRENT_TIMESTAMP \
       WHERE workspace_id = $1 AND id = $2 AND revision = $5 \
       RETURNING id, workspace_id, provider, name, description, encrypted_api_key, \
                 definition, sort_order, enabled, revision, credential_generation, validation",
    )
    .bind(&input.workspace_id)
    .bind(&input.profile_id)
    .bind(&encrypted)
    .bind(&input.actor_user_id)
    .bind(expected_revision)
    .fetch_optional(&mut **tiered.tx_mut())
    .await
    .map_err(|err| DomainError::Internal(format!("rotate BYOK credential: {err}")))?
    .ok_or_else(|| DomainError::Conflict("byok_revision_conflict".to_string()))?;
    tiered
      .commit()
      .await
      .map_err(|err| DomainError::Internal(format!("commit rotate BYOK credential: {err}")))?;
    self.notify_profiles_changed(&input.workspace_id).await;
    row_to_profile_dto(row)
  }

  pub async fn delete_byok_profile(&self, workspace_id: &str, profile_id: &str) -> Result<bool, DomainError> {
    let mut tiered = self
      .db()?
      .begin_tiered(WorkloadTier::InteractiveWrite)
      .await
      .map_err(|err| DomainError::Internal(format!("begin delete BYOK profile: {err}")))?;
    let affected = sqlx::query("DELETE FROM ai_workspace_byok_configs WHERE workspace_id = $1 AND id = $2")
      .bind(workspace_id)
      .bind(profile_id)
      .execute(&mut **tiered.tx_mut())
      .await
      .map_err(|err| DomainError::Internal(format!("delete BYOK profile: {err}")))?
      .rows_affected();
    tiered
      .commit()
      .await
      .map_err(|e| DomainError::Internal(format!("commit delete BYOK profile: {e}")))?;
    if affected == 1 {
      self.notify_profiles_changed(workspace_id).await;
    }
    Ok(affected == 1)
  }
}

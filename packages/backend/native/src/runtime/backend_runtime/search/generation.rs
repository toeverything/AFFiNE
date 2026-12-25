use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{
  DOCUMENT_PROJECTION_FAILED, EMBEDDED_GENERATION_LOST, SCHEMA_FINGERPRINT, SearchProvider, SearchTable,
  WORKSPACE_RECONCILE_FAILED,
  backoff::{
    CANDIDATE_HEARTBEAT_PURPOSE, PURPOSE, ProbeOwnerGuard, backoff_token, remove_candidate_heartbeat,
    shared_backoff_table,
  },
};
use crate::{
  runtime::{RuntimeError, RuntimeResult, SearchRuntimeConfig},
  search_index::EmbeddedSearchIndex,
};

const SUPERSEDED_BY_CONFIG: &str = "search generation superseded by configuration";
const SUPERSEDED_AFTER_PROVIDER_ERROR: &str = "search generation superseded after transient provider error";
pub(super) const RECOVERABLE_FAILURES: &[&str] = &[
  EMBEDDED_GENERATION_LOST,
  "search provider authentication failed",
  "search generation is invalid: search provider rejected projection",
  "provider_apply_failed",
  SUPERSEDED_BY_CONFIG,
  SUPERSEDED_AFTER_PROVIDER_ERROR,
];

#[derive(Clone)]
pub(super) struct ActiveGeneration {
  pub(super) id: Uuid,
  pub(super) manifest: Value,
}

impl ActiveGeneration {
  pub(super) fn physical_table(&self, table: SearchTable) -> RuntimeResult<&str> {
    self
      .manifest
      .get(table.as_str())
      .and_then(Value::as_str)
      .ok_or_else(|| RuntimeError::SearchGenerationInvalid("generation manifest is incomplete".to_string()))
  }
}

pub(super) async fn begin_generation_write(pool: &PgPool) -> RuntimeResult<sqlx::Transaction<'static, sqlx::Postgres>> {
  tokio::time::timeout(Duration::from_secs(5), async {
    loop {
      let mut tx = pool
        .begin()
        .await
        .map_err(|err| RuntimeError::database("begin search generation write", err))?;
      // A queued exclusive lock would also block unrelated snapshot writers
      // taking the shared lock.
      let acquired = sqlx::query_scalar::<_, bool>(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('search-projection-generation', 0))",
      )
      .fetch_one(&mut *tx)
      .await
      .map_err(|err| RuntimeError::database("lock search generation", err))?;
      if acquired {
        return Ok(tx);
      }
      tx.rollback()
        .await
        .map_err(|err| RuntimeError::database("release search generation transaction", err))?;
      tokio::time::sleep(Duration::from_millis(100)).await;
    }
  })
  .await
  .map_err(|_| RuntimeError::SearchIndexNotReady)?
}

pub(super) async fn ensure(
  pool: &PgPool,
  config: &SearchRuntimeConfig,
  remote: Option<&SearchProvider>,
  rebuild_embedded: bool,
  guard: Option<&ProbeOwnerGuard>,
  now_override: Option<i64>,
) -> RuntimeResult<ActiveGeneration> {
  let expected_config_hash = config_hash(config);
  let expected_provider_identity = provider_identity(config);
  let mut transaction = begin_generation_write(pool).await?;
  if let Some(guard) = guard
    && !guard.owns(&mut transaction).await?
  {
    return Err(RuntimeError::SearchIndexNotReady);
  }
  sqlx::query(
    r#"UPDATE search_projection.generations
       SET manifest=jsonb_set(manifest,'{providerIdentity}',to_jsonb($1::text),true)
       WHERE provider=$2 AND config_hash=$3 AND state IN ('building','active','draining')
         AND NOT manifest ? 'providerIdentity'"#,
  )
  .bind(&expected_provider_identity)
  .bind(&config.provider)
  .bind(&expected_config_hash)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("backfill search provider identity", error))?;
  let row = sqlx::query(
    r#"SELECT id,manifest,state,scan_high_water_sid FROM search_projection.generations
       WHERE provider=$1 AND config_hash=$2 AND schema_version=$3
         AND state IN ('building','active')
       ORDER BY (state='building') DESC LIMIT 1"#,
  )
  .bind(&config.provider)
  .bind(&expected_config_hash)
  .bind(SCHEMA_FINGERPRINT)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("load search generation", error))?;
  let (generation, needs_provision) = if let Some(row) = row {
    let state: String = row
      .try_get("state")
      .map_err(|error| RuntimeError::database("decode search generation state", error))?;
    let provisioned = row.get::<Option<i32>, _>("scan_high_water_sid").is_some();
    let generation = decode(row)?;
    if rebuild_embedded && state == "building" {
      sqlx::query(
        "UPDATE search_projection.generations SET state='failed', last_error=$2 WHERE id=$1 AND state='building'",
      )
      .bind(generation.id)
      .bind(EMBEDDED_GENERATION_LOST)
      .execute(&mut *transaction)
      .await
      .map_err(|error| RuntimeError::database("fail stale embedded generation", error))?;
      remove_candidate_heartbeat(&mut transaction, generation.id).await?;
      (
        create_generation(&mut transaction, config, expected_config_hash).await?,
        true,
      )
    } else if rebuild_embedded {
      (
        create_or_reject_failed(&mut transaction, config, expected_config_hash).await?,
        true,
      )
    } else {
      (generation, state == "building" && !provisioned)
    }
  } else {
    supersede_unused_candidate(&mut transaction, now_override).await?;
    (
      create_or_reject_failed(&mut transaction, config, expected_config_hash).await?,
      true,
    )
  };
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit search generation", error))?;

  for table in [SearchTable::Doc, SearchTable::Block] {
    let physical_table = match generation.physical_table(table) {
      Ok(physical_table) => physical_table,
      Err(error) => {
        fail(pool, &generation, &error.to_string(), guard).await?;
        return Err(error);
      }
    };
    if needs_provision
      && let Some(remote) = remote
      && let Err(error) = remote.provision(physical_table, table).await
    {
      if error.is_permanent_search_generation() {
        fail(pool, &generation, &error.to_string(), guard).await?;
      }
      return Err(error);
    }
  }
  Ok(generation)
}

async fn supersede_unused_candidate(conn: &mut sqlx::PgConnection, now_override: Option<i64>) -> RuntimeResult<()> {
  let candidate = sqlx::query_as::<_, (Uuid, String, Vec<u8>, i32, bool)>(
    r#"SELECT id,provider,config_hash,schema_version,EXISTS(
           SELECT 1 FROM search_projection.workspace_states
           WHERE generation_id=generations.id AND lease_expires_at>now())
       FROM search_projection.generations WHERE state='building' FOR NO KEY UPDATE"#,
  )
  .fetch_optional(&mut *conn)
  .await
  .map_err(|error| RuntimeError::database("load other search candidate", error))?;
  let Some((id, provider, hash, version, progressing)) = candidate else {
    return Ok(());
  };
  if progressing {
    return Err(RuntimeError::SearchIndexNotReady);
  }
  if shared_backoff_table(&mut *conn).await? {
    let held = sqlx::query_scalar::<_, i32>(
      r#"SELECT 1 FROM public.runtime_states
         WHERE ((purpose=$1 AND token_hash=$2 AND payload ? 'probe_lease_until_ms')
             OR (purpose=$4 AND token_hash=$5))
           AND COALESCE(payload->>'probe_lease_until_ms',payload->>'active_until_ms')::bigint
             > COALESCE($3,(EXTRACT(EPOCH FROM now())*1000)::bigint)
         LIMIT 1 FOR SHARE"#,
    )
    .bind(PURPOSE)
    .bind(backoff_token(&provider, &hash, version))
    .bind(now_override)
    .bind(CANDIDATE_HEARTBEAT_PURPOSE)
    .bind(id.to_string())
    .fetch_optional(&mut *conn)
    .await
    .map_err(|error| RuntimeError::database("check other search candidate owner", error))?;
    if held.is_some() {
      return Err(RuntimeError::SearchIndexNotReady);
    }
  }
  sqlx::query("UPDATE search_projection.generations SET state='failed',last_error=$2 WHERE id=$1 AND state='building'")
    .bind(id)
    .bind(SUPERSEDED_BY_CONFIG)
    .execute(&mut *conn)
    .await
    .map_err(|error| RuntimeError::database("fail superseded search generation", error))?;
  remove_candidate_heartbeat(conn, id).await?;
  Ok(())
}

pub(super) async fn load_provisioned(pool: &PgPool, config: &SearchRuntimeConfig) -> RuntimeResult<ActiveGeneration> {
  let row = sqlx::query(
    r#"SELECT id,manifest FROM search_projection.generations
       WHERE provider=$1 AND config_hash=$2 AND schema_version=$3
         AND (state='active' OR (state='building' AND scan_high_water_sid IS NOT NULL))
       ORDER BY (state='building') DESC LIMIT 1"#,
  )
  .bind(&config.provider)
  .bind(config_hash(config))
  .bind(SCHEMA_FINGERPRINT)
  .fetch_optional(pool)
  .await
  .map_err(|error| RuntimeError::database("load provisioned search generation", error))?;
  decode(row.ok_or(RuntimeError::SearchIndexNotReady)?)
}

pub(super) async fn load_active(
  pool: &PgPool,
  config: &SearchRuntimeConfig,
) -> RuntimeResult<Option<ActiveGeneration>> {
  let row = sqlx::query(
    r#"SELECT id,provider,config_hash,manifest
       FROM search_projection.generations
       WHERE state='active' AND provider=$1 AND config_hash=$2 AND schema_version=$3
       ORDER BY activated_at DESC NULLS LAST LIMIT 1"#,
  )
  .bind(&config.provider)
  .bind(config_hash(config))
  .bind(SCHEMA_FINGERPRINT)
  .fetch_optional(pool)
  .await
  .map_err(|error| RuntimeError::database("load active search generation", error))?;
  row.map(decode).transpose()
}

pub(super) async fn load_building(
  pool: &PgPool,
  config: &SearchRuntimeConfig,
) -> RuntimeResult<Option<ActiveGeneration>> {
  let row = sqlx::query(
    r#"SELECT id,provider,config_hash,manifest
       FROM search_projection.generations
       WHERE state='building' AND provider=$1 AND config_hash=$2 AND schema_version=$3
       ORDER BY created_at DESC, id DESC LIMIT 1"#,
  )
  .bind(&config.provider)
  .bind(config_hash(config))
  .bind(SCHEMA_FINGERPRINT)
  .fetch_optional(pool)
  .await
  .map_err(|error| RuntimeError::database("load building search generation", error))?;
  row.map(decode).transpose()
}

pub(super) async fn is_building_generation(pool: &PgPool, generation_id: Uuid) -> RuntimeResult<bool> {
  sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM search_projection.generations WHERE id=$1 AND state='building')")
    .bind(generation_id)
    .fetch_one(pool)
    .await
    .map_err(|error| RuntimeError::database("check building search generation", error))
}

pub(super) async fn cleanup_retired_generation(
  pool: &PgPool,
  embedded: &EmbeddedSearchIndex,
  remote: Option<&SearchProvider>,
  config: &SearchRuntimeConfig,
  now_ms: Option<i64>,
) -> RuntimeResult<bool> {
  let row = sqlx::query(
    r#"SELECT id,manifest,retain_failure_marker FROM (
         SELECT id,manifest,state,created_at,drained_at,last_error,provider,config_hash,schema_version,
                generation.state='failed'
                  AND NOT COALESCE(generation.last_error=ANY($5),false)
                  AND NOT EXISTS (
                    SELECT 1 FROM search_projection.generations replacement
                    WHERE (replacement.provider,replacement.config_hash,replacement.schema_version)
                        = (generation.provider,generation.config_hash,generation.schema_version)
                      AND (replacement.state IN ('active','building')
                        OR (replacement.state='failed'
                          AND NOT COALESCE(replacement.last_error=ANY($5),false)
                          AND (replacement.created_at,replacement.id) > (generation.created_at,generation.id)))
                  ) AS retain_failure_marker
         FROM search_projection.generations generation
         WHERE provider=$1 AND schema_version=$2
           AND (manifest->>'providerIdentity'=$3
             OR (NOT manifest ? 'providerIdentity' AND config_hash=$4))
       ) retired
       WHERE (state='failed' AND (
                (manifest='{}'::jsonb AND NOT retain_failure_marker
                  AND (last_error=$6 OR EXISTS (
                    SELECT 1 FROM search_projection.generations replacement
                    WHERE (replacement.provider,replacement.config_hash,replacement.schema_version)
                        = (retired.provider,retired.config_hash,retired.schema_version)
                      AND (replacement.state IN ('active','building')
                        OR (replacement.state='failed'
                          AND (replacement.created_at,replacement.id) > (retired.created_at,retired.id)))
                  )))
                OR (manifest<>'{}'::jsonb AND created_at < COALESCE(to_timestamp($7::bigint / 1000.0),now()) - interval '1 hour')))
          OR (state='draining' AND drained_at < COALESCE(to_timestamp($7::bigint / 1000.0),now()) - interval '24 hours')
       ORDER BY COALESCE(drained_at,created_at),id LIMIT 1"#,
  )
  .bind(&config.provider)
  .bind(SCHEMA_FINGERPRINT)
  .bind(provider_identity(config))
  .bind(config_hash(config))
  .bind(RECOVERABLE_FAILURES)
  .bind(SUPERSEDED_AFTER_PROVIDER_ERROR)
  .bind(now_ms)
  .fetch_optional(pool)
  .await
  .map_err(|error| RuntimeError::database("load retired search generation", error))?;
  let Some(row) = row else {
    return Ok(false);
  };
  let retain_failure_marker: bool = row
    .try_get("retain_failure_marker")
    .map_err(|error| RuntimeError::database("decode retired search generation state", error))?;
  let generation = decode(row)?;
  let mut invalid_asset = false;
  if generation.manifest != json!({}) {
    if let Some(provider) = remote {
      for table in [SearchTable::Doc, SearchTable::Block] {
        match generation.manifest.get(table.as_str()).and_then(Value::as_str) {
          Some(asset) if asset == expected_physical_table(generation.id, table) => {
            provider.drop_generation_asset(asset).await?;
          }
          _ => invalid_asset = true,
        }
      }
    } else {
      embedded.remove_generation(generation.id).await;
    }
  }
  if retain_failure_marker {
    sqlx::query("UPDATE search_projection.generations SET manifest='{}' WHERE id=$1 AND state='failed'")
      .bind(generation.id)
      .execute(pool)
      .await
      .map_err(|error| RuntimeError::database("retire failed search generation assets", error))?;
  } else {
    sqlx::query("DELETE FROM search_projection.generations WHERE id=$1 AND state IN ('failed','draining')")
      .bind(generation.id)
      .execute(pool)
      .await
      .map_err(|error| RuntimeError::database("delete retired search generation", error))?;
  }
  if invalid_asset {
    return Err(RuntimeError::SearchGenerationInvalid(
      "retired asset does not match its generation".to_string(),
    ));
  }
  Ok(true)
}

pub(super) async fn fail(
  pool: &PgPool,
  generation: &ActiveGeneration,
  message: &str,
  guard: Option<&ProbeOwnerGuard>,
) -> RuntimeResult<()> {
  let mut tx = pool
    .begin()
    .await
    .map_err(|error| RuntimeError::database("begin failed search generation write", error))?;
  if let Some(guard) = guard
    && !guard.owns(&mut tx).await?
  {
    return Ok(());
  }
  let failed = sqlx::query(
    "UPDATE search_projection.generations SET state='failed', last_error=$2 WHERE id=$1 AND state='building'",
  )
  .bind(generation.id)
  .bind(message)
  .execute(&mut *tx)
  .await
  .map_err(|error| RuntimeError::database("fail search generation", error))?;
  if failed.rows_affected() != 0 {
    remove_candidate_heartbeat(&mut tx, generation.id).await?;
  }
  tx.commit()
    .await
    .map_err(|error| RuntimeError::database("commit failed search generation write", error))
}

pub(super) async fn latest_permanent_failure<'e>(
  executor: impl sqlx::PgExecutor<'e>,
  provider: &str,
  config_hash: &[u8],
) -> RuntimeResult<Option<String>> {
  sqlx::query_scalar(
    r#"SELECT COALESCE(last_error,'search generation build failed')
       FROM search_projection.generations
       WHERE state='failed' AND provider=$1 AND config_hash=$2 AND schema_version=$3
         AND NOT COALESCE(last_error=ANY($4),false)
       ORDER BY created_at DESC,id DESC LIMIT 1"#,
  )
  .bind(provider)
  .bind(config_hash)
  .bind(SCHEMA_FINGERPRINT)
  .bind(RECOVERABLE_FAILURES)
  .fetch_optional(executor)
  .await
  .map_err(|error| RuntimeError::database("load failed search generation", error))
}

async fn create_or_reject_failed(
  transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  config: &SearchRuntimeConfig,
  config_hash: Vec<u8>,
) -> RuntimeResult<ActiveGeneration> {
  if let Some(failure) = latest_permanent_failure(&mut **transaction, &config.provider, &config_hash).await? {
    return Err(RuntimeError::SearchIndexFailed(failure));
  }
  sqlx::query(
    r#"UPDATE search_projection.generations SET last_error=$5
       WHERE state='failed' AND provider=$1 AND config_hash=$2 AND schema_version=$3
         AND last_error=ANY($4) AND last_error<>$5"#,
  )
  .bind(&config.provider)
  .bind(&config_hash)
  .bind(SCHEMA_FINGERPRINT)
  .bind(RECOVERABLE_FAILURES)
  .bind(SUPERSEDED_AFTER_PROVIDER_ERROR)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("supersede recoverable search generation", error))?;
  create_generation(transaction, config, config_hash).await
}

pub(super) async fn activate(
  pool: &PgPool,
  generation: &ActiveGeneration,
  config: &SearchRuntimeConfig,
  guard: Option<&ProbeOwnerGuard>,
) -> RuntimeResult<()> {
  let expected_config_hash = config_hash(config);
  let mut transaction = begin_generation_write(pool).await?;
  if let Some(guard) = guard
    && !guard.owns(&mut transaction).await?
  {
    return Err(RuntimeError::SearchIndexNotReady);
  }
  let row = sqlx::query(
    r#"SELECT generation.state,generation.provider,generation.config_hash,generation.schema_version,
              generation.scan_high_water_sid IS NOT NULL
                AND generation.scan_cursor_sid IS NOT NULL
                AND generation.scan_cursor_sid >= generation.scan_high_water_sid AS scan_complete,
              NOT EXISTS (
                SELECT 1
                FROM search_projection.workspace_states state
                WHERE state.generation_id=generation.id
                  AND state.last_error IS DISTINCT FROM $2
                  AND (
                    NOT state.covered
                    OR state.required_permission_version > state.applied_permission_version
                    OR state.pending_scope <> 'none'
                    OR state.last_error IS NOT NULL
                  )
              ) AS workspaces_covered,
              NOT EXISTS (
                SELECT 1
                FROM workspaces workspace
                WHERE workspace.sid <= COALESCE(generation.scan_high_water_sid,0)
                  AND NOT EXISTS (
                    SELECT 1
                    FROM search_projection.workspace_states state
                    WHERE state.generation_id=generation.id AND state.workspace_id=workspace.id
                  )
              ) AS workspaces_seeded,
              NOT EXISTS (
                SELECT 1 FROM search_projection.document_states state
                WHERE state.generation_id=generation.id
                  AND state.last_error IS DISTINCT FROM $3
                  AND NOT EXISTS (
                    SELECT 1 FROM search_projection.workspace_states workspace
                    WHERE workspace.generation_id=state.generation_id
                      AND workspace.workspace_id=state.workspace_id
                      AND workspace.last_error=$2
                  )
                  AND (state.target_source_version <> state.published_source_version
                    OR state.target_source_exists <> state.published_source_exists
                    OR state.target_permission_version <> state.published_permission_version)
              ) AS publications_complete
       FROM search_projection.generations generation
       WHERE generation.id=$1
       FOR UPDATE"#,
  )
  .bind(generation.id)
  .bind(WORKSPACE_RECONCILE_FAILED)
  .bind(DOCUMENT_PROJECTION_FAILED)
  .fetch_optional(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("load search generation activation state", error))?;
  let Some(row) = row else {
    return Err(RuntimeError::SearchIndexNotReady);
  };
  let state: String = row
    .try_get("state")
    .map_err(|error| RuntimeError::database("decode search generation activation state", error))?;
  let provider: String = row
    .try_get("provider")
    .map_err(|error| RuntimeError::database("decode search generation activation provider", error))?;
  let row_config_hash: Vec<u8> = row
    .try_get("config_hash")
    .map_err(|error| RuntimeError::database("decode search generation activation config hash", error))?;
  let schema_version: i32 = row
    .try_get("schema_version")
    .map_err(|error| RuntimeError::database("decode search generation activation schema", error))?;
  let scan_complete: bool = row
    .try_get("scan_complete")
    .map_err(|error| RuntimeError::database("decode search generation scan state", error))?;
  let workspaces_covered: bool = row
    .try_get("workspaces_covered")
    .map_err(|error| RuntimeError::database("decode search generation workspace coverage", error))?;
  let workspaces_seeded: bool = row
    .try_get("workspaces_seeded")
    .map_err(|error| RuntimeError::database("decode search generation workspace seed", error))?;
  let publications_complete: bool = row
    .try_get("publications_complete")
    .map_err(|error| RuntimeError::database("decode search generation publication state", error))?;
  if state == "active" {
    return Ok(());
  }
  if state != "building"
    || provider != config.provider
    || row_config_hash != expected_config_hash
    || schema_version != SCHEMA_FINGERPRINT
    || !scan_complete
    || !workspaces_covered
    || !workspaces_seeded
    || !publications_complete
  {
    return Err(RuntimeError::SearchIndexNotReady);
  }
  sqlx::query(
    "UPDATE search_projection.generations SET state='draining', drained_at=now() WHERE state='active' AND id<>$1",
  )
  .bind(generation.id)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("drain previous search generation", error))?;
  sqlx::query(
    "UPDATE search_projection.generations SET state='active', activated_at=coalesce(activated_at,now()) WHERE id=$1 \
     AND state='building'",
  )
  .bind(generation.id)
  .execute(&mut *transaction)
  .await
  .map_err(|error| RuntimeError::database("activate search generation", error))?;
  remove_candidate_heartbeat(&mut transaction, generation.id).await?;
  transaction
    .commit()
    .await
    .map_err(|error| RuntimeError::database("commit search generation activation", error))
}

pub(super) fn config_hash(config: &SearchRuntimeConfig) -> Vec<u8> {
  let mut hash = Sha256::new();
  for value in [
    &config.provider,
    &config.endpoint,
    &config.api_key,
    &config.username,
    &config.password,
  ] {
    hash.update(value.as_bytes());
    hash.update([0]);
  }
  hash.finalize().to_vec()
}

pub(super) fn provider_identity(config: &SearchRuntimeConfig) -> String {
  let mut hash = Sha256::new();
  hash.update(config.provider.as_bytes());
  hash.update([0]);
  if config.provider != "embedded" {
    hash.update(config.endpoint.trim_end_matches('/').as_bytes());
  }
  hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode(row: sqlx::postgres::PgRow) -> RuntimeResult<ActiveGeneration> {
  Ok(ActiveGeneration {
    id: row
      .try_get("id")
      .map_err(|error| RuntimeError::database("decode search generation id", error))?,
    manifest: row
      .try_get("manifest")
      .map_err(|error| RuntimeError::database("decode search generation manifest", error))?,
  })
}

pub(super) fn expected_physical_table(generation_id: Uuid, table: SearchTable) -> String {
  format!("affine_search_{}_{}", table.as_str(), generation_id.simple())
}

async fn create_generation(
  transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  config: &SearchRuntimeConfig,
  config_hash: Vec<u8>,
) -> RuntimeResult<ActiveGeneration> {
  let generation_id = Uuid::new_v4();
  let provider_identity = provider_identity(config);
  let manifest = if config.provider == "embedded" {
    json!({"doc":"doc","block":"block","providerIdentity":provider_identity})
  } else {
    json!({
      "doc":expected_physical_table(generation_id, SearchTable::Doc),
      "block":expected_physical_table(generation_id, SearchTable::Block),
      "providerIdentity":provider_identity
    })
  };
  sqlx::query(
    r#"INSERT INTO search_projection.generations
       (id,provider,state,config_hash,schema_version,manifest)
       VALUES ($1,$2,'building',$3,$4,$5)"#,
  )
  .bind(generation_id)
  .bind(&config.provider)
  .bind(&config_hash)
  .bind(SCHEMA_FINGERPRINT)
  .bind(&manifest)
  .execute(&mut **transaction)
  .await
  .map_err(|error| RuntimeError::database("create search generation", error))?;
  Ok(ActiveGeneration {
    id: generation_id,
    manifest,
  })
}

#[cfg(test)]
mod tests {
  use serde_json::json;
  use sqlx::PgPool;
  use uuid::Uuid;

  use super::{EMBEDDED_GENERATION_LOST, cleanup_retired_generation, config_hash, ensure, provider_identity};
  use crate::{
    runtime::{
      RuntimeError, SearchRuntimeConfig, backend_runtime::search::SEARCH_TEST_LOCK, migrations::migrate_search_tables,
    },
    search_index::EmbeddedSearchIndex,
  };

  #[tokio::test]
  async fn configuration_change_supersedes_an_incomplete_candidate() {
    let _guard = SEARCH_TEST_LOCK.lock().await;
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return;
    };
    let pool = PgPool::connect(&database_url).await.unwrap();
    migrate_search_tables(&pool).await.unwrap();
    let default_config = SearchRuntimeConfig::default();
    sqlx::query(
      "DELETE FROM search_projection.generations WHERE state IN ('building','active') OR (provider='embedded' AND \
       config_hash=$1)",
    )
    .bind(config_hash(&default_config))
    .execute(&pool)
    .await
    .unwrap();

    let stale_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations(id,provider,state,config_hash,schema_version)
         VALUES($1,'embedded','building',decode(repeat('00',32),'hex'),1)"#,
    )
    .bind(stale_id)
    .execute(&pool)
    .await
    .unwrap();

    let generation = ensure(&pool, &default_config, None, false, None, None).await.unwrap();
    assert_ne!(generation.id, stale_id);
    let stale: (String, Option<String>) =
      sqlx::query_as("SELECT state,last_error FROM search_projection.generations WHERE id=$1")
        .bind(stale_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stale.0, "failed");
    assert_eq!(
      stale.1.as_deref(),
      Some("search generation superseded by configuration")
    );

    let replacement = ensure(&pool, &default_config, None, true, None, None).await.unwrap();
    assert_ne!(replacement.id, generation.id);
    assert_eq!(
      sqlx::query_scalar::<_, Option<String>>("SELECT last_error FROM search_projection.generations WHERE id=$1")
        .bind(generation.id)
        .fetch_one(&pool)
        .await
        .unwrap()
        .as_deref(),
      Some(EMBEDDED_GENERATION_LOST)
    );
    sqlx::query(
      "UPDATE search_projection.generations SET scan_high_water_sid=0,scan_cursor_sid=0 WHERE id=$1 AND \
       state='building'",
    )
    .bind(replacement.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
      "UPDATE search_projection.generations SET state='active',activated_at=now() WHERE id=$1 AND state='building'",
    )
    .bind(replacement.id)
    .execute(&pool)
    .await
    .unwrap();
    let restarted = ensure(&pool, &default_config, None, true, None, None).await.unwrap();
    assert_ne!(restarted.id, replacement.id);

    sqlx::query("DELETE FROM search_projection.generations WHERE id IN ($1,$2,$3)")
      .bind(generation.id)
      .bind(replacement.id)
      .bind(restarted.id)
      .execute(&pool)
      .await
      .unwrap();
    let previous_config = SearchRuntimeConfig {
      api_key: "previous credential".to_string(),
      ..Default::default()
    };
    let current_config = SearchRuntimeConfig {
      api_key: "current credential".to_string(),
      ..previous_config.clone()
    };
    assert_ne!(config_hash(&previous_config), config_hash(&current_config));
    assert_eq!(provider_identity(&previous_config), provider_identity(&current_config));
    let retired_id = Uuid::new_v4();
    let failed_id = Uuid::new_v4();
    let manifest = json!({
      "doc":"doc",
      "block":"block",
      "providerIdentity":provider_identity(&previous_config)
    });
    sqlx::query(
      r#"INSERT INTO search_projection.generations
         (id,provider,state,config_hash,schema_version,manifest,created_at)
         VALUES($1,'embedded','failed',$3,1,$4,now() - interval '10 days'),
               ($2,'embedded','failed',$3,1,$4,now() - interval '2 days')"#,
    )
    .bind(retired_id)
    .bind(failed_id)
    .bind(config_hash(&previous_config))
    .bind(manifest)
    .execute(&pool)
    .await
    .unwrap();
    let embedded = EmbeddedSearchIndex::new();
    embedded.prepare_generation(retired_id).await;

    assert!(
      cleanup_retired_generation(&pool, &embedded, None, &current_config, None)
        .await
        .unwrap()
    );
    assert!(!embedded.has_generation(retired_id).await);
    assert!(
      !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM search_projection.generations WHERE id=$1)")
        .bind(retired_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert!(
      cleanup_retired_generation(&pool, &embedded, None, &current_config, None)
        .await
        .unwrap()
    );
    assert_eq!(
      sqlx::query_scalar::<_, serde_json::Value>("SELECT manifest FROM search_projection.generations WHERE id=$1")
        .bind(failed_id)
        .fetch_one(&pool)
        .await
        .unwrap(),
      serde_json::json!({})
    );
    assert!(matches!(
      ensure(&pool, &previous_config, None, false, None, None).await,
      Err(RuntimeError::SearchIndexFailed(_))
    ));

    let malformed_config = SearchRuntimeConfig {
      provider: "elasticsearch".to_string(),
      endpoint: "https://search.example.invalid".to_string(),
      ..Default::default()
    };
    sqlx::query("DELETE FROM search_projection.generations WHERE provider='elasticsearch' AND config_hash=$1")
      .bind(config_hash(&malformed_config))
      .execute(&pool)
      .await
      .unwrap();
    let malformed_id = Uuid::new_v4();
    sqlx::query(
      r#"INSERT INTO search_projection.generations
         (id,provider,state,config_hash,schema_version,manifest)
         VALUES($1,'elasticsearch','building',$2,1,$3)"#,
    )
    .bind(malformed_id)
    .bind(config_hash(&malformed_config))
    .bind(json!({
      "doc":"affine_search_doc_malformed",
      "providerIdentity":provider_identity(&malformed_config)
    }))
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
      ensure(&pool, &malformed_config, None, false, None, None).await,
      Err(RuntimeError::SearchGenerationInvalid(_))
    ));
    assert_eq!(
      sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT state,last_error FROM search_projection.generations WHERE id=$1"
      )
      .bind(malformed_id)
      .fetch_one(&pool)
      .await
      .unwrap(),
      (
        "failed".to_string(),
        Some("search generation is invalid: generation manifest is incomplete".to_string())
      )
    );

    sqlx::query("DELETE FROM search_projection.generations WHERE id IN ($1,$2,$3)")
      .bind(stale_id)
      .bind(failed_id)
      .bind(malformed_id)
      .execute(&pool)
      .await
      .unwrap();
  }
}

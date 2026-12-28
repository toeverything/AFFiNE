use super::StorageOperation;
mod artifact;
mod auth_session;
mod blob_access;
mod byok;
mod byok_api;
mod config_command;
mod constants;
mod control_plane;
mod copilot;
mod doc_compactor;
#[cfg(test)]
pub(in crate::runtime) use doc_compactor::compact_doc;
mod doc_storage;
mod doc_writer;
mod domain_command;
#[cfg(test)]
pub(in crate::runtime) use domain_command::invalidate_doc_blob_projection_with_history;
mod embedding;
mod embedding_api;
mod entitlement;
mod gate;
mod housekeeping;
mod invalidation;
mod journal;
mod legacy_workspace;
mod lifecycle;
mod payment;
mod permission;
mod quota_read_cache;
mod role;
mod rolling_quota;
mod runtime_state;
mod scope_compiler;
mod search;
mod session_lock;
mod strict_quota;
#[cfg(test)]
pub(super) mod tests;
mod workspace_state;
use std::{
  sync::{Arc, RwLock},
  time::Duration,
};

use byok::LocalLeasePayload;
use doc_writer::append_updates_in;
pub(super) use doc_writer::{lock_permission_generation, validate_doc_updates};
use embedding::register_artifact_source;
pub(super) use entitlement::{load_decision_time, resolve_workspace_entitlement};
pub(super) use legacy_workspace::{LegacyWorkspace, load_legacy_workspace};
use napi::{Result, Status, bindgen_prelude::Buffer, threadsafe_function::ThreadsafeFunction};
#[cfg(test)]
pub(crate) use search::SEARCH_TEST_LOCK;
use search::SearchRuntime;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
pub(super) use strict_quota::storage_usage_for_workspaces;
use tokio::sync::Mutex;
pub(super) use workspace_state::{completed as workspace_lifecycle_completed, ensure_migration_active};
use zeroize::Zeroizing;

use self::{
  blob_access::SourceIdentity,
  entitlement::{ChargeSubject, resolve_quota_charge, resolve_user_entitlement},
  invalidation::InvalidationHintV1,
  role::ServerRole,
  search::{RuntimeAggregateRequest, RuntimeSearchRequest},
  strict_quota::load_command_quota_in,
  types::{BackendRuntimeHealth, EmbeddingHealth, SearchOperationOutput},
};
use super::object_storage::ObjectStorageService;
pub(crate) use super::types;
pub(super) use super::{
  BackendRuntimeConfig, InviteQuotaConfig, RedisRuntimeConfig, RuntimeError, RuntimeResult, WorkspaceDocState,
  ensure_doc_not_deleted_in, ensure_workspace_sync_protocol_in, is_ordinary_workspace_doc, load_doc_states_in,
  load_workspace_doc_states_in, load_workspace_doc_states_page_in,
  migrations::{embedding_schema_health, migrate_all_tables},
  napi_error, to_napi_error, webpki_tls_config, workspace_lifecycle_active_in,
};
pub(super) use crate::runtime::storage_runtime::{load_current_doc_in, merge_current_doc};
use crate::{
  blocking,
  doc::try_validation_slot,
  llm::{
    ByokLocalLeaseOutput, ByokPolicyOutput, ByokProbeResultOutput, ByokProfileOutput, CreateByokLocalLeaseInput,
    CreateByokProfileInput, ProbeByokDraftInput, ProbeByokProfileInput, ReorderByokProfilesInput,
    ReplaceByokProfileInput, RotateByokCredentialInput,
  },
  runtime::config::{AppConfigChange, ServerConfig, ServerConfigHandle, save_app_config_changes},
};

pub(super) fn token_hash(token: &str) -> String {
  hex::encode(Sha256::digest(token.as_bytes()))
}

fn search_operation_output(result: RuntimeResult<serde_json::Value>) -> SearchOperationOutput {
  match result {
    Ok(value) => SearchOperationOutput {
      ok: true,
      value: Some(value),
      error_code: None,
    },
    Err(error) => SearchOperationOutput {
      ok: false,
      value: None,
      error_code: Some(
        match error {
          RuntimeError::SearchWorkspaceDenied => "workspace_denied",
          RuntimeError::SearchPermissionUnavailable => "permission_syncing",
          RuntimeError::SearchIndexNotReady => "index_not_ready",
          RuntimeError::SearchPermissionSyncing => "permission_syncing",
          RuntimeError::SearchIndexFailed(_) | RuntimeError::SearchSourceInvalid(_) => "index_failed",
          RuntimeError::SearchProviderUnavailable => "provider_unavailable",
          RuntimeError::SearchUnsupportedQuery => "unsupported_query",
          RuntimeError::InvalidInput(_) | RuntimeError::Json { .. } => "invalid_request",
          _ => "internal",
        }
        .to_string(),
      ),
    },
  }
}

#[derive(Clone)]
#[napi_derive::napi]
pub struct BackendRuntime {
  server_config: Arc<ServerConfig>,
  bootstrap_private_key: Option<Arc<Zeroizing<String>>>,
  role: ServerRole,
  script_mode: bool,
  config: Arc<RwLock<Arc<BackendRuntimeConfig>>>,
  config_reload: Arc<Mutex<()>>,
  pool: Arc<Mutex<Option<PgPool>>>,
  storage_pool: std::sync::OnceLock<Arc<Mutex<Option<PgPool>>>>,
  embedding_health: Arc<RwLock<EmbeddingHealth>>,
  object_storage: Arc<RwLock<Arc<ObjectStorageService>>>,
  embedding: Arc<Mutex<Option<Arc<embedding::EmbeddingService>>>>,
  embedding_worker: Arc<Mutex<Option<embedding::WorkerHandle>>>,
  embedding_telemetry: Arc<embedding::Telemetry>,
  search: Arc<Mutex<Option<Arc<SearchRuntime>>>>,
  managed_token_providers: Arc<copilot::ManagedTokenProviderCache>,
  permission_telemetry: permission::PermissionTelemetry,
  blob_access: Arc<Mutex<Option<Arc<blob_access::BlobAccessService>>>>,
  invalidation: Arc<Mutex<Option<Arc<invalidation::InvalidationRuntime>>>>,
  invalidation_events: invalidation::InvalidationEvents,
  quota_read_cache: Arc<Mutex<Option<Arc<quota_read_cache::QuotaReadCache>>>>,
  payment: Arc<Mutex<Option<Arc<payment::PaymentRuntime>>>>,
  license_health_worker: Arc<Mutex<Option<entitlement::LicenseHealthWorker>>>,
}

#[napi_derive::napi]
impl BackendRuntime {
  #[napi(constructor)]
  pub fn new(
    server_config: &ServerConfigHandle,
    private_key: Option<String>,
    permission_telemetry: Option<ThreadsafeFunction<String, (), String, Status, true, true, 1024>>,
    invalidation_events: Option<ThreadsafeFunction<String, (), String, Status, true, true, 1024>>,
  ) -> Result<Self> {
    let (role, script_mode) = ServerRole::from_environment().map_err(napi_error)?;
    let config =
      BackendRuntimeConfig::from_server_config(private_key.clone(), &server_config.inner).map_err(to_napi_error)?;
    let object_storage = server_config.inner.object_storage().clone();
    let embedding_telemetry = Arc::new(embedding::Telemetry::new(
      server_config
        .inner
        .baseline()
        .pointer("/metrics/enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false),
    ));
    Ok(Self {
      server_config: Arc::clone(&server_config.inner),
      bootstrap_private_key: private_key.map(|key| Arc::new(Zeroizing::new(key))),
      role,
      script_mode,
      config: Arc::new(RwLock::new(Arc::new(config))),
      config_reload: Arc::new(Mutex::new(())),
      pool: Arc::new(Mutex::new(None)),
      storage_pool: Default::default(),
      embedding_health: Arc::new(RwLock::new(EmbeddingHealth::disabled("runtime_not_started", None))),
      object_storage: Arc::new(RwLock::new(Arc::new(object_storage))),
      embedding: Arc::new(Mutex::new(None)),
      embedding_worker: Arc::new(Mutex::new(None)),
      embedding_telemetry,
      search: Arc::new(Mutex::new(None)),
      managed_token_providers: Arc::new(Default::default()),
      permission_telemetry: permission::PermissionTelemetry::from_threadsafe_function(permission_telemetry),
      blob_access: Arc::new(Mutex::new(None)),
      invalidation: Arc::new(Mutex::new(None)),
      invalidation_events: invalidation::InvalidationEvents::from_threadsafe_function(invalidation_events),
      quota_read_cache: Arc::new(Mutex::new(None)),
      payment: Arc::new(Mutex::new(None)),
      license_health_worker: Arc::new(Mutex::new(None)),
    })
  }

  async fn storage_pool(&self) -> RuntimeResult<PgPool> {
    let Some(pool) = self.storage_pool.get() else {
      return self.pool().await;
    };
    pool
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| RuntimeError::invalid_state("StorageRuntime must be started before using storage operations"))
  }

  pub(crate) async fn pool(&self) -> RuntimeResult<PgPool> {
    self
      .pool
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| RuntimeError::invalid_state("BackendRuntime must be started before using postgres operations"))
  }

  fn require_background(&self) -> Result<()> {
    if self.role.owns_background() {
      Ok(())
    } else {
      Err(napi_error(format!(
        "backend runtime role {} does not own background work",
        self.role.as_str()
      )))
    }
  }

  async fn search_runtime(&self) -> Result<Arc<SearchRuntime>> {
    self
      .search
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| napi_error("search_provider_not_ready"))
  }

  async fn reconcile_embedding_workspace(&self, workspace_id: &str) -> Result<()> {
    let enabled = sqlx::query_scalar::<_, bool>("SELECT enable_doc_embedding FROM workspaces WHERE id=$1")
      .bind(workspace_id)
      .fetch_optional(&self.pool().await?)
      .await
      .map_err(|error| to_napi_error(RuntimeError::database("load workspace embedding setting failed", error)))?
      .unwrap_or(false);
    self
      .sync_embedding_state(types::SyncEmbeddingStateInput {
        workspace_id: workspace_id.to_string(),
        enabled,
        documents: None,
        priority: None,
        wait_for_ready_ms: None,
      })
      .await?;
    Ok(())
  }

  pub(crate) fn config(&self) -> RuntimeResult<Arc<BackendRuntimeConfig>> {
    self
      .config
      .read()
      .map(|config| Arc::clone(&config))
      .map_err(|_| RuntimeError::invalid_state("BackendRuntime config lock poisoned"))
  }

  pub(crate) fn object_storage(&self) -> RuntimeResult<Arc<ObjectStorageService>> {
    self
      .object_storage
      .read()
      .map(|service| Arc::clone(&service))
      .map_err(|_| RuntimeError::invalid_state("object storage service lock poisoned"))
  }

  pub(crate) fn embedding_schema_ready(&self) -> RuntimeResult<bool> {
    self
      .embedding_health
      .read()
      .map(|health| health.schema_version.is_some())
      .map_err(|_| RuntimeError::invalid_state("embedding health lock poisoned"))
  }

  fn update_config(&self, config: BackendRuntimeConfig) -> RuntimeResult<()> {
    self
      .managed_token_providers
      .write()
      .map_err(|_| RuntimeError::invalid_state("managed token provider cache lock poisoned"))?
      .clear();
    *self
      .config
      .write()
      .map_err(|_| RuntimeError::invalid_state("BackendRuntime config lock poisoned"))? = Arc::new(config);
    Ok(())
  }

  async fn payment_runtime(&self) -> Result<Arc<payment::PaymentRuntime>> {
    self
      .payment
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| napi_error("payment_runtime_not_ready"))
  }

  #[napi]
  pub fn attach_storage_runtime(&self, runtime: &crate::runtime::storage_runtime::StorageRuntime) -> Result<()> {
    self
      .storage_pool
      .set(runtime.shared_pool())
      .map_err(|_| napi_error("BackendRuntime storage runtime is already attached"))
  }
}

impl BackendRuntime {
  async fn apply_embedding_health(&self, pool: PgPool, mut health: EmbeddingHealth) -> RuntimeResult<()> {
    if self.script_mode {
      health.enabled = false;
      health.state = "disabled".to_string();
      health.reason = Some("script_runtime".to_string());
      health.worker_running = false;
    } else if health.enabled {
      let mut service = self.embedding.lock().await;
      if service.is_none() {
        let provider = copilot::BackgroundEmbeddingProvider::new(
          pool.clone(),
          Arc::clone(&self.config),
          Arc::clone(&self.managed_token_providers),
        );
        *service = Some(embedding::EmbeddingService::with_telemetry(
          pool,
          self.object_storage()?,
          provider,
          Arc::clone(&self.embedding_telemetry),
        ));
      }
      let embedding = service
        .as_ref()
        .cloned()
        .ok_or_else(|| RuntimeError::invalid_state("embedding service initialization failed"))?;
      drop(service);

      let mut worker = self.embedding_worker.lock().await;
      if worker.is_none() && self.role.owns_background() {
        let settings = embedding::WorkerSettings::from_environment()?;
        if settings.concurrency > 0 {
          let config = self.config()?;
          let deployment = match config.deployment {
            crate::runtime::Deployment::Cloud => "cloud",
            crate::runtime::Deployment::SelfHosted => "selfhosted",
          };
          let options =
            crate::runtime::pg_connect_options(&config.database_url, config.deployment, "embedding-worker")?
              .application_name(&format!("affine:{deployment}:embedding-worker:v4"));
          let worker_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections((settings.concurrency + 1).clamp(2, 10))
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy_with(options);
          let provider = copilot::BackgroundEmbeddingProvider::new(
            worker_pool.clone(),
            Arc::clone(&self.config),
            Arc::clone(&self.managed_token_providers),
          );
          *worker = Some(embedding::start_worker(
            embedding.with_worker_pool(worker_pool.clone(), provider),
            settings,
            Some(worker_pool),
          ));
        }
      }
      health.worker_running = worker.is_some();
    }

    *self
      .embedding_health
      .write()
      .map_err(|_| RuntimeError::invalid_state("embedding health lock poisoned"))? = health;
    Ok(())
  }

  async fn embedding_service(&self) -> Result<Arc<embedding::EmbeddingService>> {
    self
      .embedding
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| napi_error("embedding_unavailable"))
  }
}

use super::{entitlement_input_error, parse_quantity, parse_target_type};

pub(in crate::runtime) async fn lock_current_doc_read(
  transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<()> {
  domain_command::lock_workspace_storage_shared(transaction, workspace_id).await?;
  domain_command::lock_workspace_doc_update(transaction, workspace_id, doc_id).await
}

pub(super) async fn try_lock_current_doc_read(
  transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
  workspace_id: &str,
  doc_id: &str,
) -> RuntimeResult<bool> {
  if !super::try_lock_workspace_storage_shared_transaction(transaction, workspace_id).await? {
    return Ok(false);
  }
  domain_command::try_lock_workspace_doc_update(transaction, workspace_id, doc_id).await
}

pub(super) use super::{CurrentDoc, CurrentDocUpdate};

#[cfg(test)]
mod search_output_tests {
  use super::*;

  #[test]
  fn search_operation_output_maps_source_invalid_to_index_failed() {
    let output = search_operation_output(Err(RuntimeError::SearchSourceInvalid(
      "corrupt root snapshot".to_string(),
    )));
    assert!(!output.ok);
    assert!(output.value.is_none());
    assert_eq!(output.error_code.as_deref(), Some("index_failed"));
  }
}

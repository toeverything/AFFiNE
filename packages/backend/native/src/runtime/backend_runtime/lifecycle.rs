use std::{sync::Arc, time::Duration};

use napi::Result;
use sqlx::{Row, postgres::PgPoolOptions};

use super::{
  BackendRuntime, BackendRuntimeConfig, BackendRuntimeHealth, EmbeddingHealth, RuntimeError, RuntimeResult,
  SearchRuntime, blob_access, embedding_schema_health, invalidation,
  invalidation::{InvalidationHintV1, InvalidationTarget},
  napi_error,
  payment::PaymentRuntime,
  quota_read_cache, to_napi_error,
};

#[napi_derive::napi]
impl BackendRuntime {
  #[napi]
  pub async fn start(&self) -> Result<()> {
    self.start_inner().await.map_err(to_napi_error)
  }

  pub(super) async fn start_inner(&self) -> RuntimeResult<()> {
    let mut guard = self.pool.lock().await;
    if guard.is_some() {
      return Ok(());
    }

    let config = self.config()?;
    let connect_options =
      crate::runtime::pg_connect_options(&config.database_url, config.deployment, self.role.as_str())?;
    let pool = PgPoolOptions::new()
      .max_connections(5)
      .acquire_timeout(Duration::from_secs(5))
      .connect_with(connect_options)
      .await
      .map_err(|err| RuntimeError::database("BackendRuntime failed to connect postgres", err))?;

    sqlx::query("SELECT 1")
      .execute(&pool)
      .await
      .map_err(|err| RuntimeError::database("BackendRuntime postgres health check failed", err))?;

    let initialized = async {
      let baseline = BackendRuntimeConfig::from_server_config(
        self.bootstrap_private_key.as_ref().map(|key| key.to_string()),
        &self.server_config,
      )?;
      let config = baseline
        .with_db_overrides_from_server_config(&pool, &self.server_config)
        .await?;
      let deployment = config.deployment;
      let redis = config.redis.clone();
      self.update_config(config)?;
      let config = self.config()?;
      let payment = if config.payment.enabled || config.payment.revenuecat.is_some() {
        Some(Arc::new(
          PaymentRuntime::new(
            &config.database_url,
            &config.payment,
            config.deployment,
            config.private_key.as_str(),
          )
          .await?,
        ))
      } else {
        None
      };
      *self.payment.lock().await = payment;
      let storage_baseline = self.server_config.object_storage().clone();
      let object_storage = storage_baseline.with_db_overrides(&pool).await?;
      *self
        .object_storage
        .write()
        .map_err(|_| RuntimeError::invalid_state("object storage service lock poisoned"))? = Arc::new(object_storage);
      let blob_access = self.role.owns_blob_access().then(|| {
        Arc::new(blob_access::BlobAccessService::new(
          pool.clone(),
          self.object_storage().expect("object storage initialized"),
          deployment,
          self.permission_telemetry.clone(),
        ))
      });
      if let Some(service) = blob_access.as_ref() {
        service.start_stream_cleanup();
      }
      *self.blob_access.lock().await = blob_access.clone();
      let quota_read_cache = Arc::new(quota_read_cache::QuotaReadCache::new(
        pool.clone(),
        deployment,
        self.permission_telemetry.clone(),
      ));
      *self.quota_read_cache.lock().await = Some(quota_read_cache.clone());
      if !self.script_mode {
        let mut targets: Vec<Arc<dyn invalidation::InvalidationTarget>> = Vec::with_capacity(3);
        if let Some(service) = blob_access {
          targets.push(service);
        }
        targets.push(quota_read_cache.clone());
        targets.push(Arc::new(invalidation::EventInvalidationTarget(
          self.invalidation_events.clone(),
        )));
        let target = Arc::new(invalidation::CompositeInvalidationTarget(targets));
        let invalidation_runtime = invalidation::InvalidationRuntime::start(&redis, true, target).await;
        quota_read_cache.attach_invalidation(&invalidation_runtime);
        *self.invalidation.lock().await = Some(invalidation_runtime);
      }
      if !self.script_mode && deployment == crate::runtime::Deployment::SelfHosted {
        self.admit_offline_licenses(&pool).await?;
      }
      if payment_worker_enabled(self.role) {
        let payment = self.payment.lock().await.as_ref().cloned();
        let invalidation = self.invalidation.lock().await.as_ref().cloned();
        if let (Some(payment), Some(invalidation)) = (payment, invalidation) {
          payment.start_worker(invalidation).await;
        }
      }

      let embedding_health = embedding_schema_health(&pool).await?;
      if !self.script_mode {
        let config = self.config()?;
        if config.search.enabled {
          if config.search.provider == "embedded" && !self.role.allows_embedded_search() {
            return Err(RuntimeError::config(format!(
              "embedded search is only available for the allinone role (current role: {})",
              self.role.as_str()
            )));
          }
          let mut search = SearchRuntime::with_telemetry(
            pool.clone(),
            config.search.clone(),
            config.deployment,
            self.permission_telemetry.clone(),
          )?;
          if self.role.owns_background() {
            search = search.with_worker_pool(create_search_worker_pool(&config, self.role)?);
          }
          let search = Arc::new(search);
          if self.role.owns_background() {
            search.initialize().await?;
          }
          *self.search.lock().await = Some(search);
        } else {
          *self.search.lock().await = None;
        }
      }
      if self.script_mode {
        *self.search.lock().await = None;
      }
      self.apply_embedding_health(pool.clone(), embedding_health).await
    }
    .await;
    if let Err(error) = initialized {
      self.rollback_start().await;
      pool.close().await;
      return Err(error);
    }

    *guard = Some(pool);
    drop(guard);
    if !self.script_mode && self.config()?.deployment == crate::runtime::Deployment::SelfHosted {
      let result = tokio::time::timeout(std::time::Duration::from_secs(30), self.check_licenses(true)).await;
      let (outcome, changes) = match result {
        Ok(Ok(result)) => (
          if result.transient_failure { "partial" } else { "success" },
          result.changes.len(),
        ),
        _ => ("error", 0),
      };
      self.permission_telemetry.license_health(outcome, changes);
    }
    self.sync_license_health_worker().await?;
    Ok(())
  }

  async fn rollback_start(&self) {
    if let Some(worker) = self.license_health_worker.lock().await.take() {
      worker.stop().await;
    }
    if let Some(payment) = self.payment.lock().await.take() {
      payment.stop().await;
    }
    if let Some(invalidation) = self.invalidation.lock().await.take() {
      invalidation.stop().await;
    }
    if let Some(search) = self.search.lock().await.take() {
      search.close_worker_pool().await;
    }
    if let Some(worker) = self.embedding_worker.lock().await.take() {
      worker.stop().await;
    }
    self.embedding.lock().await.take();
    self.blob_access.lock().await.take();
    if let Some(cache) = self.quota_read_cache.lock().await.take() {
      cache.flush_metrics().await;
    }
    if let Ok(mut health) = self.embedding_health.write() {
      *health = EmbeddingHealth::disabled("runtime_not_started", None);
    }
  }

  pub(super) async fn publish_invalidation(&self, hint: InvalidationHintV1) {
    if let Some(invalidation) = self.invalidation.lock().await.as_ref().cloned() {
      invalidation.publish(hint).await;
      return;
    }
    if let Some(cache) = self.quota_read_cache.lock().await.as_ref().cloned() {
      cache.invalidate(&hint).await;
    }
    if let Some(blob_access) = self.blob_access.lock().await.as_ref().cloned() {
      blob_access.invalidate(&hint).await;
    }
  }

  #[napi]
  pub async fn stop(&self) -> Result<()> {
    self.rollback_start().await;
    let pool = self.pool.lock().await.take();
    if let Some(pool) = pool {
      pool.close().await;
    }
    self.permission_telemetry.shutdown();
    self.invalidation_events.shutdown();
    Ok(())
  }

  #[napi]
  pub async fn reload_config(&self) -> Result<()> {
    let _reload = self.config_reload.lock().await;
    let pool = self.pool().await.map_err(to_napi_error)?;
    let config = BackendRuntimeConfig::from_server_config(
      self.bootstrap_private_key.as_ref().map(|key| key.to_string()),
      &self.server_config,
    )
    .map_err(to_napi_error)?
    .with_db_overrides_from_server_config(&pool, &self.server_config)
    .await
    .map_err(to_napi_error)?;
    let object_storage = self
      .server_config
      .object_storage()
      .clone()
      .with_db_overrides(&pool)
      .await
      .map_err(to_napi_error)?;
    let search = if !self.script_mode && config.search.enabled {
      if config.search.provider == "embedded" && !self.role.allows_embedded_search() {
        return Err(napi_error(format!(
          "embedded search is only available for the allinone role (current role: {})",
          self.role.as_str()
        )));
      }
      let mut search = SearchRuntime::with_telemetry(
        pool.clone(),
        config.search.clone(),
        config.deployment,
        self.permission_telemetry.clone(),
      )
      .map_err(to_napi_error)?;
      if self.role.owns_background() {
        search = search.with_worker_pool(create_search_worker_pool(&config, self.role).map_err(to_napi_error)?);
      }
      let search = Arc::new(search);
      if self.role.owns_background() {
        search.initialize().await.map_err(to_napi_error)?;
      }
      Some(search)
    } else {
      None
    };
    let object_storage = Arc::new(object_storage);
    let blob_access = self.role.owns_blob_access().then(|| {
      Arc::new(blob_access::BlobAccessService::new(
        pool.clone(),
        object_storage.clone(),
        config.deployment,
        self.permission_telemetry.clone(),
      ))
    });
    let quota_read_cache = Arc::new(quota_read_cache::QuotaReadCache::new(
      pool.clone(),
      config.deployment,
      self.permission_telemetry.clone(),
    ));
    let payment = if config.payment.enabled || config.payment.revenuecat.is_some() {
      Some(Arc::new(
        PaymentRuntime::new(
          &config.database_url,
          &config.payment,
          config.deployment,
          config.private_key.as_str(),
        )
        .await
        .map_err(to_napi_error)?,
      ))
    } else {
      None
    };
    let embedding = self.embedding.lock().await.as_ref().cloned();
    if let Some(embedding) = embedding {
      embedding
        .reload_object_storage(Arc::clone(&object_storage))
        .map_err(to_napi_error)?;
    }
    let redis_config = config.redis.clone();
    let invalidation_blob_access = blob_access.clone();
    let invalidation_quota_cache = quota_read_cache.clone();
    let active_payment = payment.clone();
    let (previous_search, previous_cache, previous_payment) = {
      let mut search_guard = self.search.lock().await;
      let mut blob_access_guard = self.blob_access.lock().await;
      let mut quota_cache_guard = self.quota_read_cache.lock().await;
      let mut payment_guard = self.payment.lock().await;
      let mut token_providers = self
        .managed_token_providers
        .write()
        .map_err(|_| napi_error("managed token provider cache lock poisoned"))?;
      let mut config_guard = self
        .config
        .write()
        .map_err(|_| napi_error("BackendRuntime config lock poisoned"))?;
      let mut object_storage_guard = self
        .object_storage
        .write()
        .map_err(|_| napi_error("object storage service lock poisoned"))?;
      token_providers.clear();
      *config_guard = Arc::new(config);
      *object_storage_guard = object_storage;
      let previous_search = std::mem::replace(&mut *search_guard, search);
      if let Some(service) = blob_access.as_ref() {
        service.start_stream_cleanup();
      }
      *blob_access_guard = blob_access;
      (
        previous_search,
        quota_cache_guard.replace(quota_read_cache),
        std::mem::replace(&mut *payment_guard, payment),
      )
    };
    let active_invalidation = if !self.script_mode {
      let mut targets: Vec<Arc<dyn invalidation::InvalidationTarget>> = Vec::with_capacity(3);
      if let Some(service) = invalidation_blob_access {
        targets.push(service);
      }
      targets.push(invalidation_quota_cache.clone());
      targets.push(Arc::new(invalidation::EventInvalidationTarget(
        self.invalidation_events.clone(),
      )));
      let target = Arc::new(invalidation::CompositeInvalidationTarget(targets));
      let runtime = invalidation::InvalidationRuntime::start(&redis_config, true, target).await;
      invalidation_quota_cache.attach_invalidation(&runtime);
      Some(runtime)
    } else {
      None
    };
    let previous_invalidation = std::mem::replace(&mut *self.invalidation.lock().await, active_invalidation.clone());
    if payment_worker_enabled(self.role)
      && let (Some(payment), Some(invalidation)) = (active_payment, active_invalidation)
    {
      payment.start_worker(invalidation).await;
    }
    if let Some(search) = previous_search {
      search.close_worker_pool().await;
    }
    if let Some(cache) = previous_cache {
      cache.flush_metrics().await;
    }
    if let Some(invalidation) = previous_invalidation {
      invalidation.stop().await;
    }
    if let Some(payment) = previous_payment {
      payment.stop().await;
    }
    self.sync_license_health_worker().await.map_err(to_napi_error)?;
    Ok(())
  }

  async fn sync_license_health_worker(&self) -> RuntimeResult<()> {
    let enabled = !self.script_mode
      && self.role.owns_background()
      && self.config()?.deployment == crate::runtime::Deployment::SelfHosted;
    let mut worker = self.license_health_worker.lock().await;
    if enabled && worker.is_none() {
      *worker = Some(super::entitlement::LicenseHealthWorker::start(self.clone()));
    } else if !enabled && let Some(active) = worker.take() {
      active.stop().await;
    }
    Ok(())
  }

  #[napi]
  pub async fn health(&self) -> Result<BackendRuntimeHealth> {
    let pool = self.pool.lock().await.as_ref().cloned();
    let database_connected = match pool.as_ref() {
      Some(pool) => sqlx::query("SELECT 1")
        .fetch_one(pool)
        .await
        .map(|row| row.try_get::<i32, _>(0).unwrap_or(0) == 1)
        .unwrap_or(false),
      None => false,
    };
    let embedding = self
      .embedding_health
      .read()
      .map_err(|_| napi_error("embedding health lock poisoned"))?
      .clone();
    let invalidation = self
      .invalidation
      .lock()
      .await
      .as_ref()
      .map(|runtime| runtime.health())
      .unwrap_or_else(|| crate::runtime::types::InvalidationHealth {
        state: "disabled".to_string(),
        reconnects: 0,
        decode_failures: 0,
        received: 0,
        published: 0,
        publish_failures: 0,
      });

    let redis_db = self
      .config()
      .ok()
      .and_then(|config| crate::runtime::parse_redis_db(config.redis.url.as_deref()));

    Ok(BackendRuntimeHealth {
      started: pool.is_some(),
      database_connected,
      baseline_version: crate::runtime::BASELINE_VERSION.to_string(),
      redis_db,
      embedding,
      invalidation,
    })
  }
}

fn create_search_worker_pool(config: &BackendRuntimeConfig, role: super::ServerRole) -> RuntimeResult<sqlx::PgPool> {
  let concurrency = SearchRuntime::default_worker_concurrency(config.deployment);
  let max_connections = (concurrency as u32 + 4).clamp(4, 20);
  let worker_role = format!("{}:search-worker", role.as_str());
  let connect_options = crate::runtime::pg_connect_options(&config.database_url, config.deployment, &worker_role)?;
  Ok(
    PgPoolOptions::new()
      .max_connections(max_connections)
      .acquire_timeout(Duration::from_secs(5))
      .connect_lazy_with(connect_options),
  )
}

fn payment_worker_enabled(role: super::ServerRole) -> bool {
  role.owns_background()
    && (std::env::var("NODE_ENV").as_deref() != Ok("test")
      || std::env::var("AFFINE_PAYMENT_WORKER").as_deref() == Ok("1"))
}

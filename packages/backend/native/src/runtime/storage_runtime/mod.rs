mod blob_cleanup;
mod blob_reconciliation;
mod capabilities;
mod config;
mod current_doc;
pub(super) mod doc_blob_refs;
mod workspace_cleanup;
mod workspace_cleanup_checkpoint;
mod workspace_cleanup_namespace;
use std::sync::{Arc, RwLock};

pub use capabilities::StorageProviderCapabilities;
use capabilities::storage_provider_capabilities;
pub(in crate::runtime) use config::StorageRuntimeConfig;
pub(super) use current_doc::load_current_doc;
pub(in crate::runtime) use current_doc::{
  CurrentDoc, CurrentDocUpdate, load_current_doc_bounded_in, load_current_doc_in, merge_current_doc,
  merge_current_doc_with_limits, merge_current_updates_with_limits,
};
use napi::bindgen_prelude::Buffer;
use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgPoolOptions};
use tokio::sync::Mutex;

pub(super) use super::{
  RuntimeError, RuntimeResult, blob_ref_projection_error_code, load_workspace_doc_states_in, lock_current_doc_read,
  migrations::migrate_runtime_tables,
  napi_error, to_napi_error,
  types::{
    RuntimeBlobCleanupResult, RuntimeBlobMetadataBackfillResult, RuntimeDocBlobRefsResult, RuntimeMultipartUploadInit,
    RuntimeMultipartUploadPart, RuntimeObjectGetResult, RuntimeObjectMetadata, RuntimeObjectStoragePutOptions,
    RuntimePresignedObjectRequest, RuntimeWorkspaceStorageReconcileResult,
  },
};
use super::{
  StorageOperation,
  object_storage::{
    self, ObjectStorageService, StorageBackendConfig,
    types::{ObjectDeleteOutcome, ObjectKey, ObjectLocator, ObjectPrefix, StorageScope},
  },
};
use crate::runtime::config::{ServerConfig, ServerConfigHandle};

type Result<T> = RuntimeResult<T>;

use workspace_cleanup_checkpoint::{
  delete_orphan_storage_rows, embedding_tables_exist, load_integer_cursor, load_object_cursor, mark_checkpoint_failed,
  reconcile_orphan_storage_rows, save_integer_cursor, save_object_cursor,
};
use workspace_cleanup_namespace::{
  NAMESPACE_SHARDS, NamespaceKind, NamespaceShard, comment_object_identity, workspace_id_from_prefix,
};

#[napi_derive::napi(object)]
pub struct StorageRuntimeHealth {
  pub started: bool,
  pub database_connected: bool,
  pub provider_configured: bool,
  pub provider: Option<String>,
  pub bucket: Option<String>,
}

#[napi_derive::napi(object)]
pub struct StorageUploadUrlConfig {
  pub proxy_upload: bool,
  pub url_prefix: Option<String>,
}

#[napi_derive::napi]
pub struct StorageRuntime {
  config: RwLock<StorageRuntimeConfig>,
  server_config: Arc<ServerConfig>,
  pool: Arc<Mutex<Option<PgPool>>>,
}

#[napi_derive::napi]
impl StorageRuntime {
  #[napi(constructor)]
  pub fn new(server_config: &ServerConfigHandle) -> napi::Result<Self> {
    let config = StorageRuntimeConfig::from_server_config(&server_config.inner).map_err(to_napi_error)?;
    Ok(Self {
      config: RwLock::new(config),
      server_config: Arc::clone(&server_config.inner),
      pool: Arc::new(Mutex::new(None)),
    })
  }

  #[napi]
  pub async fn start(&self) -> napi::Result<()> {
    self.start_inner().await.map_err(to_napi_error)
  }

  async fn start_inner(&self) -> RuntimeResult<()> {
    let mut guard = self.pool.lock().await;
    if guard.is_some() {
      return Ok(());
    }

    let database_url = self.config()?.database_url;
    let connect_options =
      crate::runtime::pg_connect_options(&database_url, self.server_config.deployment(), "storage")?;
    let pool = PgPoolOptions::new()
      .max_connections(5)
      .acquire_timeout(std::time::Duration::from_secs(5))
      .connect_with(connect_options)
      .await
      .map_err(|err| RuntimeError::database("StorageRuntime failed to connect postgres", err))?;

    sqlx::query("SELECT 1")
      .execute(&pool)
      .await
      .map_err(|err| RuntimeError::database("StorageRuntime postgres health check failed", err))?;

    let baseline = StorageRuntimeConfig::from_server_config(&self.server_config)?;
    let config = baseline.with_db_overrides(&pool).await?;
    self.update_config(config)?;
    *guard = Some(pool);
    Ok(())
  }

  #[napi]
  pub async fn reload_config(&self) -> napi::Result<()> {
    let pool = self.pool().await.map_err(to_napi_error)?;
    let baseline = StorageRuntimeConfig::from_server_config(&self.server_config).map_err(to_napi_error)?;
    let config = baseline.with_db_overrides(&pool).await.map_err(to_napi_error)?;
    self.update_config(config).map_err(to_napi_error)
  }

  #[napi]
  pub async fn stop(&self) -> napi::Result<()> {
    let pool = self.pool.lock().await.take();
    if let Some(pool) = pool {
      pool.close().await;
    }
    Ok(())
  }

  #[napi]
  pub async fn run_migrations(&self) -> napi::Result<()> {
    let pool = self.pool().await?;
    migrate_runtime_tables(&pool).await.map_err(to_napi_error)
  }

  #[napi]
  pub async fn health(&self) -> napi::Result<StorageRuntimeHealth> {
    self.health_inner().await.map_err(to_napi_error)
  }

  #[napi]
  pub fn blob_provider(&self) -> napi::Result<Option<String>> {
    self
      .config()
      .map(|config| {
        config
          .object_storage
          .backends
          .get("blob")
          .map(|backend| backend.provider().to_string())
      })
      .map_err(to_napi_error)
  }

  async fn health_inner(&self) -> RuntimeResult<StorageRuntimeHealth> {
    let pool = self.pool.lock().await.as_ref().cloned();
    let database_connected = match pool.as_ref() {
      Some(pool) => sqlx::query("SELECT 1")
        .fetch_one(pool)
        .await
        .map(|row| row.try_get::<i32, _>(0).unwrap_or(0) == 1)
        .unwrap_or(false),
      None => false,
    };
    let service = self.config()?.object_storage;
    let backend = service.backends.get("blob").cloned();

    Ok(StorageRuntimeHealth {
      started: pool.is_some(),
      database_connected,
      provider_configured: service.is_configured(),
      provider: backend.as_ref().map(|backend| backend.provider().to_string()),
      bucket: backend.as_ref().map(|backend| backend.bucket().to_string()),
    })
  }

  #[napi]
  pub async fn provider_capabilities(&self, scope: String) -> napi::Result<StorageProviderCapabilities> {
    self
      .backend_for_scope(&scope)
      .map(|backend| storage_provider_capabilities(&backend))
      .map_err(to_napi_error)
  }

  #[napi]
  pub fn is_local_storage(&self, scope: String) -> napi::Result<bool> {
    self
      .backend_for_scope(&scope)
      .map(|backend| {
        matches!(
          backend,
          StorageBackendConfig::Fs(_) | StorageBackendConfig::Assetpack(_)
        )
      })
      .map_err(to_napi_error)
  }

  #[napi]
  pub fn upload_url_config(&self, scope: String) -> napi::Result<Option<StorageUploadUrlConfig>> {
    match self.backend_for_scope(&scope).map_err(to_napi_error)? {
      StorageBackendConfig::S3(config) if config.use_presigned_url => Ok(Some(StorageUploadUrlConfig {
        proxy_upload: config.proxy_upload,
        url_prefix: config.upload_url_prefix,
      })),
      _ => Ok(None),
    }
  }

  #[napi]
  pub fn sign_upload_token(
    &self,
    scope: String,
    path: String,
    fields: Vec<Value>,
    expires_at: i64,
  ) -> napi::Result<Option<String>> {
    match self.backend_for_scope(&scope).map_err(to_napi_error)? {
      StorageBackendConfig::S3(config) => config
        .proxy_upload_token(&path, &fields, expires_at)
        .map_err(|err| to_napi_error(err.into())),
      _ => Ok(None),
    }
  }

  #[napi]
  pub fn verify_upload_token(
    &self,
    scope: String,
    path: String,
    fields: Vec<Value>,
    expires_at: i64,
    token: String,
  ) -> napi::Result<bool> {
    match self.backend_for_scope(&scope).map_err(to_napi_error)? {
      StorageBackendConfig::S3(config) => config
        .verify_proxy_upload_token(&path, &fields, expires_at, &token)
        .map_err(|err| to_napi_error(err.into())),
      _ => Ok(false),
    }
  }

  #[napi]
  pub async fn put_object(
    &self,
    scope: String,
    key: String,
    body: Buffer,
    metadata: Option<RuntimeObjectStoragePutOptions>,
  ) -> napi::Result<RuntimeObjectMetadata> {
    let locator = ObjectLocator::new_writer(&scope, key)?;
    let operation = self.acquire_object_operation(&locator, true).await?;
    let result = self
      .object_storage()?
      .put(&locator, body.to_vec(), metadata.map(Into::into).unwrap_or_default())
      .await;
    operation.release().await?;
    result.map(Into::into).map_err(to_napi_error)
  }

  #[napi]
  pub async fn head_object(&self, scope: String, key: String) -> napi::Result<Option<RuntimeObjectMetadata>> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    let metadata = self.object_storage()?.head(&locator).await.map_err(to_napi_error)?;
    Ok(metadata.map(Into::into))
  }

  #[napi]
  pub async fn get_object(&self, scope: String, key: String) -> napi::Result<Option<RuntimeObjectGetResult>> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    let object = self.object_storage()?.get(&locator).await.map_err(to_napi_error)?;
    Ok(object.map(Into::into))
  }

  #[napi]
  pub async fn delete_object(&self, scope: String, key: String) -> napi::Result<()> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    let operation = self.acquire_object_operation(&locator, false).await?;
    let result = self.object_storage()?.delete(&locator).await;
    operation.release().await?;
    result.map_err(to_napi_error)
  }

  #[napi]
  pub async fn presign_put(
    &self,
    scope: String,
    key: String,
    metadata: Option<RuntimeObjectStoragePutOptions>,
  ) -> napi::Result<Option<RuntimePresignedObjectRequest>> {
    let locator = ObjectLocator::new_writer(&scope, key)?;
    self
      .object_storage()?
      .presign_put(&locator, metadata.map(Into::into).unwrap_or_default())
      .await
      .map_err(to_napi_error)?
      .map(TryInto::try_into)
      .transpose()
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn presign_get(&self, scope: String, key: String) -> napi::Result<Option<RuntimePresignedObjectRequest>> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    self
      .object_storage()?
      .presign_get(&locator)
      .await
      .map_err(to_napi_error)?
      .map(TryInto::try_into)
      .transpose()
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn create_multipart_upload(
    &self,
    scope: String,
    key: String,
    metadata: Option<RuntimeObjectStoragePutOptions>,
  ) -> napi::Result<Option<RuntimeMultipartUploadInit>> {
    let locator = ObjectLocator::new_writer(&scope, key)?;
    let operation = self.acquire_object_operation(&locator, true).await?;
    let result = self
      .object_storage()?
      .create_multipart_upload(&locator, metadata.map(Into::into).unwrap_or_default())
      .await;
    operation.release().await?;
    result.map(|upload| upload.map(Into::into)).map_err(to_napi_error)
  }

  #[napi]
  pub async fn presign_upload_part(
    &self,
    scope: String,
    key: String,
    upload_id: String,
    part_number: i32,
  ) -> napi::Result<Option<RuntimePresignedObjectRequest>> {
    let locator = ObjectLocator::new_writer(&scope, key)?;
    self
      .object_storage()?
      .presign_upload_part(&locator, &upload_id, part_number)
      .await
      .map_err(to_napi_error)?
      .map(TryInto::try_into)
      .transpose()
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn proxy_upload_part(
    &self,
    scope: String,
    key: String,
    upload_id: String,
    part_number: i32,
    body: Buffer,
    content_length: Option<i64>,
  ) -> napi::Result<Option<String>> {
    let locator = ObjectLocator::new_writer(&scope, key)?;
    let operation = self.acquire_object_operation(&locator, true).await?;
    let result = self
      .object_storage()?
      .upload_part(&locator, &upload_id, part_number, body.to_vec(), content_length)
      .await;
    operation.release().await?;
    result.map_err(to_napi_error)
  }

  #[napi]
  pub async fn list_multipart_upload_parts(
    &self,
    scope: String,
    key: String,
    upload_id: String,
  ) -> napi::Result<Option<Vec<RuntimeMultipartUploadPart>>> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    self
      .object_storage()?
      .list_multipart_upload_parts(&locator, &upload_id)
      .await
      .map(|parts| parts.map(|parts| parts.into_iter().map(Into::into).collect()))
      .map_err(to_napi_error)
  }

  #[napi]
  pub async fn complete_multipart_upload(
    &self,
    scope: String,
    key: String,
    upload_id: String,
    parts: Vec<RuntimeMultipartUploadPart>,
  ) -> napi::Result<bool> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    let operation = self.acquire_object_operation(&locator, true).await?;
    let result = self
      .object_storage()?
      .complete_multipart_upload(&locator, &upload_id, parts.into_iter().map(Into::into).collect())
      .await;
    operation.release().await?;
    result.map_err(to_napi_error)
  }

  #[napi]
  pub async fn abort_multipart_upload(&self, scope: String, key: String, upload_id: String) -> napi::Result<bool> {
    let locator = ObjectLocator::new(StorageScope::parse(&scope)?, ObjectKey::new(key)?);
    let operation = self.acquire_object_operation(&locator, false).await?;
    let result = self
      .object_storage()?
      .abort_multipart_upload(&locator, &upload_id)
      .await;
    operation.release().await?;
    result.map_err(to_napi_error)
  }

  fn config(&self) -> Result<StorageRuntimeConfig> {
    self
      .config
      .read()
      .map(|config| config.clone())
      .map_err(|_| RuntimeError::invalid_state("StorageRuntime config lock poisoned"))
  }

  fn update_config(&self, config: StorageRuntimeConfig) -> Result<()> {
    *self
      .config
      .write()
      .map_err(|_| RuntimeError::invalid_state("StorageRuntime config lock poisoned"))? = config;
    Ok(())
  }

  fn object_storage(&self) -> Result<ObjectStorageService> {
    Ok(self.config()?.object_storage)
  }

  fn backend_for_scope(&self, scope: &str) -> Result<StorageBackendConfig> {
    let scope = StorageScope::parse(scope)?;
    self.config()?.object_storage.backend_for_scope(scope)
  }

  async fn acquire_object_operation(&self, locator: &ObjectLocator, require_owner: bool) -> Result<StorageOperation> {
    let owner = locator.lifecycle_owner()?;
    let pool = self.pool().await?;
    let mut operation = StorageOperation::acquire(&pool, &owner, Some(locator.key.as_str())).await?;
    if require_owner {
      let exists = match locator.scope {
        StorageScope::Avatar => {
          let user_id = owner.strip_prefix("avatar:").unwrap_or(&owner);
          sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users WHERE id=$1)")
            .bind(user_id)
            .fetch_one(operation.connection())
            .await
        }
        StorageScope::Blob | StorageScope::Copilot => {
          sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=$1)")
            .bind(&owner)
            .fetch_one(operation.connection())
            .await
        }
      }
      .map_err(|error| RuntimeError::database("check storage lifecycle owner", error))?;
      if !exists {
        operation.release().await?;
        return Err(RuntimeError::invalid_state("storage lifecycle owner does not exist"));
      }
    }
    Ok(operation)
  }

  pub(crate) async fn object_storage_delete_many(
    &self,
    scope: StorageScope,
    keys: Vec<String>,
  ) -> Result<Vec<ObjectDeleteOutcome>> {
    let keys = keys
      .into_iter()
      .map(ObjectKey::new)
      .collect::<object_storage::error::ObjectStorageResult<Vec<_>>>()?;
    self.object_storage()?.delete_many(scope, keys).await
  }

  pub(crate) async fn object_storage_list_page(
    &self,
    scope: StorageScope,
    prefix: Option<String>,
    continuation_token: Option<String>,
    start_after: Option<String>,
    delimiter: Option<String>,
    max_keys: i32,
  ) -> Result<object_storage::types::ObjectListPage> {
    let prefix = prefix.map(ObjectPrefix::new).transpose()?;
    let start_after = start_after.map(ObjectKey::new).transpose()?;
    self
      .object_storage()?
      .list_page(scope, prefix, continuation_token, start_after, delimiter, max_keys)
      .await
  }

  pub(crate) async fn object_storage_head(&self, key: String) -> Result<Option<RuntimeObjectMetadata>> {
    let locator = ObjectLocator::new(StorageScope::Blob, ObjectKey::new(key)?);
    let metadata = self.object_storage()?.head(&locator).await?;
    Ok(metadata.map(Into::into))
  }

  pub(super) fn shared_pool(&self) -> Arc<Mutex<Option<PgPool>>> {
    Arc::clone(&self.pool)
  }

  async fn pool(&self) -> Result<PgPool> {
    self
      .pool
      .lock()
      .await
      .as_ref()
      .cloned()
      .ok_or_else(|| RuntimeError::invalid_state("StorageRuntime must be started before using postgres operations"))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn presign_and_blob_provider_run_without_postgres() {
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("config.json");
    std::fs::write(
      &config_path,
      r#"{
        "deployment": { "type": "cloud" },
        "storages": {
          "blob.storage": {
            "provider": "aws-s3",
            "bucket": "test-bucket",
            "config": {
              "region": "us-east-1",
              "endpoint": "https://s3.us-east-1.amazonaws.com",
              "credentials": {
                "accessKeyId": "key",
                "secretAccessKey": "secret"
              }
            }
          }
        }
      }"#,
    )
    .unwrap();
    let handle = ServerConfigHandle {
      inner: Arc::new(ServerConfig::open(&config_path, None).unwrap()),
    };
    let runtime = StorageRuntime::new(&handle).unwrap();
    assert_eq!(runtime.blob_provider().unwrap().as_deref(), Some("aws-s3"));

    let put = runtime
      .presign_put("blob".to_string(), "ws-1/.reservations/res-1/key-1".to_string(), None)
      .await
      .unwrap()
      .unwrap();
    assert!(put.url.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256"));

    let part = runtime
      .presign_upload_part(
        "blob".to_string(),
        "ws-1/.reservations/res-1/key-1".to_string(),
        "upload-1".to_string(),
        1,
      )
      .await
      .unwrap()
      .unwrap();
    assert!(part.url.contains("partNumber=1"));

    let mut updated = runtime.config().unwrap();
    updated.object_storage.backends.remove("blob");
    runtime.update_config(updated).unwrap();
    assert_eq!(runtime.blob_provider().unwrap(), None);
  }
}

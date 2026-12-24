mod candidate;
mod claim;
mod index;
mod read;
mod source;
mod store;
mod telemetry;
mod types;
mod worker;

use std::{
  collections::HashMap,
  sync::{
    Arc, Mutex as StdMutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
  },
  time::{Duration, Instant},
};

use claim::{claim_index_probe, claim_projection, release_index_probe, release_projection};
use sqlx::PgPool;
pub(super) use telemetry::Telemetry;
use tokio::sync::Notify;
pub(super) use types::EmbeddingTarget;
use types::*;

use super::{
  RuntimeError, RuntimeResult,
  copilot::{BackgroundEmbeddingProvider, EmbeddingProviderError},
  domain_command::{lock_workspace_doc_update, lock_workspace_storage_shared},
  is_ordinary_workspace_doc, load_doc_states_in, load_legacy_workspace_in, workspace_lifecycle_active_in,
};
use crate::runtime::object_storage::ObjectStorageService;

async fn legacy_document_ids(pool: &PgPool, workspace_id: &str) -> RuntimeResult<Option<Vec<String>>> {
  let mut connection = pool
    .acquire()
    .await
    .map_err(|error| RuntimeError::database("load embedding document membership", error))?;
  if workspace_lifecycle_active_in(&mut connection).await? {
    Ok(None)
  } else {
    let legacy = load_legacy_workspace_in(&mut connection, workspace_id).await?;
    Ok(Some(legacy.active_doc_ids().into_iter().collect()))
  }
}

fn extraction_file_name(mime_type: &str) -> String {
  let extension = match mime_type {
    "application/pdf" => "pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
    "text/csv" => "csv",
    "text/markdown" => "md",
    "text/plain" => "txt",
    _ => "bin",
  };
  format!("artifact.{extension}")
}

pub(super) struct EmbeddingService {
  pool: PgPool,
  object_storage: Arc<RwLock<Arc<ObjectStorageService>>>,
  provider: BackgroundEmbeddingProvider,
  signals: Arc<WorkerSignals>,
  telemetry: Arc<Telemetry>,
  candidate_cancellations: StdMutex<HashMap<String, Option<tokio::sync::watch::Sender<bool>>>>,
}

struct WorkerSignals {
  work_wake: Notify,
  probe_wake: Notify,
  gc_wake: Notify,
  probe_dirty: AtomicBool,
  clock_start: Instant,
  managed_cooldown_until_ms: AtomicU64,
  managed_failure_streak: AtomicU64,
}

impl WorkerSignals {
  fn now_ms(&self) -> u64 {
    self.clock_start.elapsed().as_millis() as u64
  }

  fn managed_failure(&self) {
    let streak = self
      .managed_failure_streak
      .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |streak| Some((streak + 1).min(6)))
      .unwrap_or_default();
    let delay = (2000 << streak.min(5)).min(60_000);
    self
      .managed_cooldown_until_ms
      .fetch_max(self.now_ms() + delay, Ordering::Relaxed);
  }

  fn managed_success(&self) {
    if self.managed_wait().is_zero() {
      self.managed_failure_streak.store(0, Ordering::Relaxed);
    }
  }

  fn managed_wait(&self) -> Duration {
    Duration::from_millis(
      self
        .managed_cooldown_until_ms
        .load(Ordering::Relaxed)
        .saturating_sub(self.now_ms()),
    )
  }
}

pub(super) use worker::{WorkerHandle, WorkerSettings, start as start_worker};

impl EmbeddingService {
  #[cfg(test)]
  pub(super) fn new(
    pool: PgPool,
    object_storage: Arc<ObjectStorageService>,
    provider: BackgroundEmbeddingProvider,
  ) -> Arc<Self> {
    Self::with_telemetry(pool, object_storage, provider, Arc::new(Telemetry::default()))
  }

  pub(super) fn with_telemetry(
    pool: PgPool,
    object_storage: Arc<ObjectStorageService>,
    provider: BackgroundEmbeddingProvider,
    telemetry: Arc<Telemetry>,
  ) -> Arc<Self> {
    Arc::new(Self {
      pool,
      object_storage: Arc::new(RwLock::new(object_storage)),
      provider,
      signals: Arc::new(WorkerSignals {
        work_wake: Notify::new(),
        probe_wake: Notify::new(),
        gc_wake: Notify::new(),
        probe_dirty: AtomicBool::new(false),
        clock_start: Instant::now(),
        managed_cooldown_until_ms: AtomicU64::new(0),
        managed_failure_streak: AtomicU64::new(0),
      }),
      telemetry,
      candidate_cancellations: StdMutex::new(HashMap::new()),
    })
  }

  pub(super) fn with_worker_pool(&self, pool: PgPool, provider: BackgroundEmbeddingProvider) -> Arc<Self> {
    Arc::new(Self {
      pool,
      provider,
      object_storage: Arc::clone(&self.object_storage),
      signals: Arc::clone(&self.signals),
      telemetry: Arc::clone(&self.telemetry),
      candidate_cancellations: StdMutex::new(HashMap::new()),
    })
  }

  async fn embed(
    &self,
    workspace_id: &str,
    fingerprint: &str,
    inputs: Vec<String>,
    task_type: &str,
  ) -> Result<Vec<Vec<f32>>, EmbeddingProviderError> {
    self.provider.embed(workspace_id, fingerprint, inputs, task_type).await
  }

  fn wake(&self) {
    self.signals.work_wake.notify_one();
  }

  fn wake_probe(&self) {
    self.signals.probe_dirty.store(true, Ordering::Relaxed);
    self.signals.probe_wake.notify_one();
  }

  pub(super) async fn sync_workspace(
    &self,
    workspace_id: &str,
    enabled: bool,
    target: Option<EmbeddingTarget>,
  ) -> RuntimeResult<WorkspaceEmbeddingState> {
    let (state, probe_due) = index::sync_workspace(&self.pool, workspace_id, enabled, target).await?;
    if probe_due {
      self.wake_probe();
    }
    self.wake();
    Ok(state)
  }

  pub(super) async fn sync_documents(
    &self,
    workspace_id: &str,
    documents: &[crate::runtime::types::DocumentEmbeddingProjectionInput],
    priority: i32,
  ) -> RuntimeResult<()> {
    source::sync_documents(&self.pool, workspace_id, documents, priority).await?;
    self.wake();
    Ok(())
  }

  pub(super) async fn wait_for_documents(
    &self,
    workspace_id: &str,
    documents: &[crate::runtime::types::DocumentEmbeddingProjectionInput],
    timeout: std::time::Duration,
  ) -> RuntimeResult<()> {
    if documents.is_empty() {
      return Ok(());
    }
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
      let (ready, failed) = source::document_readiness(&self.pool, workspace_id, documents).await?;
      if failed > 0 {
        return Err(RuntimeError::invalid_state("embedding_selected_sources_failed"));
      }
      if ready == documents.len() as i64 {
        return Ok(());
      }
      if tokio::time::Instant::now() >= deadline {
        return Err(RuntimeError::invalid_state("embedding_selected_sources_processing"));
      }
      tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
  }

  fn object_storage(&self) -> RuntimeResult<Arc<ObjectStorageService>> {
    self
      .object_storage
      .read()
      .map(|storage| Arc::clone(&storage))
      .map_err(|_| RuntimeError::invalid_state("embedding object storage lock poisoned"))
  }

  pub(super) fn reload_object_storage(&self, storage: Arc<ObjectStorageService>) -> RuntimeResult<()> {
    *self
      .object_storage
      .write()
      .map_err(|_| RuntimeError::invalid_state("embedding object storage lock poisoned"))? = storage;
    self.wake_probe();
    self.wake();
    Ok(())
  }

  pub(super) async fn read_source_content(
    &self,
    input: &crate::runtime::types::ReadEmbeddingSourceContentInput,
  ) -> RuntimeResult<crate::runtime::types::RuntimeEmbeddingSourceContent> {
    read::read_source_content(&self.pool, self.object_storage()?, input).await
  }

  pub(super) async fn match_candidates(
    &self,
    input: &crate::runtime::types::MatchEmbeddingCandidatesInput,
  ) -> RuntimeResult<Vec<crate::runtime::types::RuntimeEmbeddingCandidate>> {
    let Some(request_id) = input.request_id.as_deref() else {
      return candidate::match_candidates(&self.pool, &self.provider, input, None).await;
    };
    if request_id.is_empty() || request_id.len() > 128 {
      return Err(RuntimeError::invalid_input("embedding_candidate_request_id_invalid"));
    }
    let (sender, mut receiver) = tokio::sync::watch::channel(false);
    {
      let mut cancellations = self
        .candidate_cancellations
        .lock()
        .map_err(|_| RuntimeError::invalid_state("embedding_candidate_cancellation_lock_poisoned"))?;
      if cancellations.remove(request_id).is_some() {
        return Err(RuntimeError::invalid_state("embedding_search_aborted"));
      }
      cancellations.insert(request_id.to_string(), Some(sender));
    }
    let result = candidate::match_candidates(&self.pool, &self.provider, input, Some(&mut receiver)).await;
    self
      .candidate_cancellations
      .lock()
      .map_err(|_| RuntimeError::invalid_state("embedding_candidate_cancellation_lock_poisoned"))?
      .remove(request_id);
    result
  }

  pub(super) fn cancel_candidate_request(&self, request_id: &str) -> RuntimeResult<()> {
    let mut cancellations = self
      .candidate_cancellations
      .lock()
      .map_err(|_| RuntimeError::invalid_state("embedding_candidate_cancellation_lock_poisoned"))?;
    if let Some(Some(sender)) = cancellations.remove(request_id) {
      sender.send_replace(true);
    } else {
      cancellations.insert(request_id.to_string(), None);
    }
    Ok(())
  }

  async fn claim(&self, owner: &str) -> RuntimeResult<Option<ProjectionClaim>> {
    claim_projection(&self.pool, owner).await
  }

  async fn claim_probe(&self, owner: &str) -> RuntimeResult<Option<IndexProbeClaim>> {
    claim_index_probe(&self.pool, owner).await
  }

  async fn complete_probe(&self, claim: &IndexProbeClaim) -> RuntimeResult<()> {
    store::complete_index_probe(&self.pool, claim).await
  }

  async fn fail_probe(&self, claim: &IndexProbeClaim, code: &str, fanout_peers: bool) -> RuntimeResult<()> {
    store::fail_index_probe(&self.pool, claim, code, fanout_peers).await
  }

  async fn commit(&self, claim: &ProjectionClaim, chunks: &[MaterializedChunk]) -> RuntimeResult<String> {
    store::commit_token(&self.pool, claim, chunks).await
  }

  async fn fail(&self, claim: &ProjectionClaim, failure: EmbeddingFailure) -> RuntimeResult<()> {
    store::fail_projection(&self.pool, claim, failure).await
  }

  pub(super) async fn queue_sample(&self) -> RuntimeResult<(i64, i64)> {
    store::queue_sample(&self.pool).await
  }

  async fn gc(&self, reconcile: bool, normalize_managed: bool) -> RuntimeResult<EmbeddingGcResult> {
    store::gc(&self.pool, reconcile, normalize_managed).await
  }
}

pub(super) use store::database_paused;

pub(in crate::runtime::backend_runtime) async fn workspace_progress(
  pool: &PgPool,
  workspace_id: &str,
) -> RuntimeResult<(i64, i64)> {
  store::workspace_progress(pool, workspace_id).await
}

pub(in crate::runtime::backend_runtime) async fn register_artifact_source(
  pool: &PgPool,
  artifact: &crate::runtime::types::RuntimeWorkspaceArtifact,
  schema_ready: bool,
) -> RuntimeResult<()> {
  if !schema_ready {
    return Ok(());
  }
  uuid::Uuid::parse_str(&artifact.id).map_err(|_| RuntimeError::invalid_input("artifact_id_invalid"))?;
  source::register_artifact(pool, artifact).await
}

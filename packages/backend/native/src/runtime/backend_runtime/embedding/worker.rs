use std::{
  ops::Range,
  sync::{Arc, atomic::Ordering},
  time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use doc_extractor::Doc;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

use super::{
  ChunkLocator, EmbeddingFailure, EmbeddingProviderError, EmbeddingService, FailureClass, IndexProbeClaim,
  MaterializedChunk, ProjectionClaim, RuntimeError, RuntimeResult, extraction_file_name, failure_class,
  release_index_probe, release_projection, store, telemetry::Stage,
};
use crate::runtime::object_storage::types::{ObjectKey, ObjectLocator, StorageScope};

const MAX_INPUT_BYTES: usize = 50 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
const MAX_TOKENS: usize = 1_000_000;
const MAX_CHUNKS: usize = 2048;
const MAX_TOKENIZER_WINDOW_BYTES: usize = 4096;
const MAX_UNBROKEN_TOKENIZE_BYTES: usize = 512;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(60);
const EMPTY_PROBE_INTERVAL: Duration = Duration::from_secs(5);
const IDLE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkOutcome {
  Idle,
  Processed,
  Backoff,
}

impl WorkOutcome {
  fn retry_delay(self, retry_secs: u64) -> Option<Duration> {
    (retry_secs > 0 || self == Self::Backoff).then(|| Duration::from_secs(retry_secs).max(IDLE_WAIT))
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProviderEmbeddingLimits {
  max_chunk_tokens: usize,
  max_batch_items: usize,
  max_batch_tokens: usize,
}

const OPENAI_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 7_168,
  max_batch_items: 100,
  max_batch_tokens: 200_000,
};

const GEMINI_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 100,
  max_batch_tokens: 100_000,
};

const VERTEX_EMBEDDING_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 100,
  max_batch_tokens: 15_000,
};

const VERTEX_GEMINI_EMBEDDING_001_LIMITS: ProviderEmbeddingLimits = ProviderEmbeddingLimits {
  max_chunk_tokens: 1_536,
  max_batch_items: 1,
  max_batch_tokens: 15_000,
};

pub(in crate::runtime::backend_runtime) struct WorkerSettings {
  pub(in crate::runtime::backend_runtime) concurrency: u32,
  pub(in crate::runtime::backend_runtime) cold_paused: bool,
}

impl WorkerSettings {
  pub(in crate::runtime::backend_runtime) fn from_environment() -> RuntimeResult<Self> {
    let [enabled, concurrency, paused] = [
      "AFFINE_EMBEDDING_WORKER",
      "AFFINE_EMBEDDING_CONCURRENCY",
      "AFFINE_EMBEDDING_PAUSED",
    ];
    Self::parse(
      worker_env(enabled)?.as_deref(),
      worker_env(concurrency)?.as_deref(),
      worker_env(paused)?.as_deref(),
      std::env::var("NODE_ENV").as_deref() == Ok("test"),
    )
  }

  pub(in crate::runtime::backend_runtime) fn cold_pause_from_environment() -> RuntimeResult<bool> {
    worker_flag(
      "AFFINE_EMBEDDING_PAUSED",
      worker_env("AFFINE_EMBEDDING_PAUSED")?.as_deref(),
      false,
    )
  }

  fn parse(enabled: Option<&str>, concurrency: Option<&str>, paused: Option<&str>, test: bool) -> RuntimeResult<Self> {
    let enabled = worker_flag("AFFINE_EMBEDDING_WORKER", enabled, !test)?;
    let concurrency = concurrency
      .unwrap_or("4")
      .parse::<u32>()
      .ok()
      .filter(|value| *value <= 16)
      .ok_or_else(|| RuntimeError::config("AFFINE_EMBEDDING_CONCURRENCY must be between 0 and 16"))?;
    Ok(Self {
      concurrency: if enabled { concurrency } else { 0 },
      cold_paused: worker_flag("AFFINE_EMBEDDING_PAUSED", paused, false)?,
    })
  }
}

fn worker_env(key: &str) -> RuntimeResult<Option<String>> {
  match std::env::var(key) {
    Ok(value) => Ok(Some(value)),
    Err(std::env::VarError::NotPresent) => Ok(None),
    Err(error) => Err(RuntimeError::config(format!("{key}: {error}"))),
  }
}

fn worker_flag(key: &str, value: Option<&str>, default: bool) -> RuntimeResult<bool> {
  match value {
    Some("1" | "true") => Ok(true),
    Some("0" | "false") => Ok(false),
    None => Ok(default),
    Some(_) => Err(RuntimeError::config(format!("{key} must be 0, 1, false or true"))),
  }
}

pub(in crate::runtime::backend_runtime) struct WorkerHandle {
  stop: watch::Sender<bool>,
  tasks: Vec<JoinHandle<()>>,
  worker_pool: Option<PgPool>,
}

impl WorkerHandle {
  pub(in crate::runtime::backend_runtime) async fn stop(self) {
    let _ = self.stop.send(true);
    for task in self.tasks {
      let _ = task.await;
    }
    if let Some(worker_pool) = self.worker_pool {
      worker_pool.close().await;
    }
  }
}

pub(in crate::runtime::backend_runtime) fn start(
  service: Arc<EmbeddingService>,
  settings: WorkerSettings,
  worker_pool: Option<PgPool>,
) -> WorkerHandle {
  let (stop, _) = watch::channel(false);
  let owner = format!("{}:{}", std::process::id(), Uuid::new_v4());
  let mut tasks = Vec::with_capacity(settings.concurrency as usize + 1);
  service.telemetry.paused.store(true, Ordering::Relaxed);
  tasks.push(tokio::spawn(coordinator_loop(
    Arc::clone(&service),
    format!("{owner}:probe"),
    settings.cold_paused,
    stop.subscribe(),
  )));
  for slot in 0..settings.concurrency {
    tasks.push(tokio::spawn(projection_slot_loop(
      Arc::clone(&service),
      format!("{owner}:{slot}"),
      slot,
      stop.subscribe(),
    )));
  }
  WorkerHandle {
    stop,
    tasks,
    worker_pool,
  }
}

async fn coordinator_loop(
  service: Arc<EmbeddingService>,
  owner: String,
  cold_paused: bool,
  stopping: watch::Receiver<bool>,
) {
  tokio::join!(
    refresh_pause(&service, cold_paused, stopping.clone()),
    gc_loop(&service, stopping.clone()),
    probe_loop(&service, &owner, stopping),
  );
}

async fn refresh_pause(service: &EmbeddingService, cold_paused: bool, mut stopping: watch::Receiver<bool>) {
  let mut tick = tokio::time::interval(IDLE_WAIT);
  tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
  loop {
    let paused = tokio::select! {
      biased;
      _ = stopping.changed() => break,
      paused = async {
        tick.tick().await;
        if cold_paused {
          return true;
        }
        match tokio::time::timeout(IDLE_WAIT, store::database_paused(&service.pool)).await {
          Ok(Ok(paused)) => paused,
          Ok(Err(error)) => {
            record_worker_error(service, &error);
            true
          }
          Err(_) => {
            service.telemetry.add(&service.telemetry.timeouts, 1);
            true
          }
        }
      } => paused,
    };
    if service.telemetry.paused.swap(paused, Ordering::Relaxed) != paused {
      service.signals.work_wake.notify_waiters();
      service.signals.probe_wake.notify_waiters();
      service.signals.gc_wake.notify_waiters();
    }
  }
}

async fn gc_loop(service: &EmbeddingService, mut stopping: watch::Receiver<bool>) {
  let mut next_gc = Instant::now() + Duration::from_secs(10);
  let mut next_reconcile = Instant::now() + Duration::from_secs(300);
  let mut managed_pending_drained = false;
  loop {
    let wake = service.signals.gc_wake.notified();
    let paused = service.telemetry.paused.load(Ordering::Relaxed);
    tokio::select! {
      biased;
      _ = stopping.changed() => break,
      _ = wake => continue,
      _ = tokio::time::sleep_until(next_gc.into()), if !paused => {}
    }
    let _metric = service.telemetry.measure(Stage::Gc);
    let reconcile = Instant::now() >= next_reconcile;
    let result = tokio::select! {
      biased;
      _ = stopping.changed() => break,
      result = service.gc(reconcile, !managed_pending_drained || reconcile) => result,
    };
    let backlog = match result {
      Ok(result) => {
        if reconcile {
          next_reconcile = Instant::now() + Duration::from_secs(300);
        }
        if let Some(normalized) = result.normalized {
          managed_pending_drained = normalized < 5000;
        }
        if result.indexes > 0 || result.chunks > 0 {
          eprintln!(
            "embedding garbage collection removed {} indexes and {} chunks",
            result.indexes, result.chunks
          );
        }
        result.backlog
      }
      Err(error) => {
        record_worker_error(service, &error);
        true
      }
    };
    next_gc = Instant::now() + Duration::from_secs(if backlog { 10 } else { 300 });
  }
}

async fn probe_loop(service: &EmbeddingService, owner: &str, mut stopping: watch::Receiver<bool>) {
  let mut probe = None;
  let mut next_probe = Instant::now();
  let mut backoff_until = next_probe;
  loop {
    let wake = service.signals.probe_wake.notified();
    let paused = service.telemetry.paused.load(Ordering::Relaxed);
    if !paused && service.signals.probe_dirty.swap(false, Ordering::Relaxed) {
      next_probe = Instant::now().max(backoff_until);
    }
    tokio::select! {
      biased;
      _ = stopping.changed() => break,
      _ = wake => continue,
      _ = tokio::time::sleep_until(next_probe.into()), if !paused => {}
    }
    // A wake only changes the next wait. Once claimed, a probe runs until
    // completion or shutdown.
    let result = tokio::select! {
      biased;
      _ = stopping.changed() => break,
      result = process_probe(service, owner, &mut probe) => result,
    };
    let now = Instant::now();
    next_probe = match result {
      Ok(WorkOutcome::Processed) => now,
      Ok(WorkOutcome::Backoff) => {
        backoff_until = now + IDLE_WAIT;
        backoff_until
      }
      Ok(WorkOutcome::Idle) => now + EMPTY_PROBE_INTERVAL,
      Err(error) => {
        record_worker_error(service, &error);
        if let Some(probe) = probe.take() {
          release_on_stop(service, release_index_probe(&service.pool, &probe)).await;
        }
        Instant::now() + EMPTY_PROBE_INTERVAL
      }
    };
  }
  if let Some(probe) = probe {
    release_on_stop(service, release_index_probe(&service.pool, &probe)).await;
  }
}

async fn projection_slot_loop(
  service: Arc<EmbeddingService>,
  owner: String,
  slot: u32,
  mut stopping: watch::Receiver<bool>,
) {
  let mut claim = None;
  let mut outcome = WorkOutcome::Idle;
  let mut retry_secs = 0;
  loop {
    tokio::select! {
      biased;
      _ = stopping.changed() => break,
      result = async {
        let wake = service.signals.work_wake.notified();
        if service.telemetry.paused.load(Ordering::Relaxed) {
          wake.await;
          return Ok(WorkOutcome::Idle);
        }
        if let Some(delay) = outcome.retry_delay(retry_secs) {
          tokio::time::sleep(delay).await;
        } else if outcome == WorkOutcome::Idle {
          tokio::select! {
            _ = wake => {}
            _ = tokio::time::sleep(IDLE_WAIT) => {}
          }
        }
        while !service.telemetry.paused.load(Ordering::Relaxed) {
          let delay = service.signals.managed_wait();
          if delay.is_zero() {
            return process_projection(&service, &owner, &mut claim).await;
          }
          service.telemetry.add(&service.telemetry.backpressure, 1);
          tokio::time::sleep(delay + Duration::from_millis(u64::from(slot) * 17)).await;
        }
        Ok(WorkOutcome::Idle)
      } => {
        match result {
          Ok(work) => {
            claim = None;
            outcome = work;
            retry_secs = 0;
          }
          Err(error) => {
            retry_secs = (retry_secs * 2).clamp(2, 60);
            record_worker_error(&service, &error);
            if let Some(claim) = claim.take() {
              release_on_stop(&service, release_projection(&service.pool, &claim)).await;
            }
          }
        }
      }
    }
  }
  if let Some(claim) = claim {
    release_on_stop(&service, release_projection(&service.pool, &claim)).await;
  }
}

async fn release_on_stop(service: &EmbeddingService, release: impl Future<Output = RuntimeResult<()>>) {
  match tokio::time::timeout(IDLE_WAIT, release).await {
    Ok(Ok(())) => {}
    Ok(Err(error)) => record_worker_error(service, &error),
    Err(_) => {
      service.telemetry.add(&service.telemetry.timeouts, 1);
      eprintln!("release embedding claim on shutdown timed out");
    }
  }
}

fn record_worker_error(service: &EmbeddingService, error: &RuntimeError) {
  service.telemetry.add(&service.telemetry.errors, 1);
  if error.to_string().contains("statement timeout") || error.to_string().contains("pool timed out") {
    service.telemetry.add(&service.telemetry.timeouts, 1);
  }
  eprintln!("embedding worker failed: {error}");
}

async fn process_probe(
  service: &EmbeddingService,
  owner: &str,
  active_probe: &mut Option<IndexProbeClaim>,
) -> RuntimeResult<WorkOutcome> {
  let _metric = service.telemetry.measure(Stage::Probe);
  *active_probe = service.claim_probe(owner).await?;
  let Some(probe) = active_probe.as_ref() else {
    return Ok(WorkOutcome::Idle);
  };
  let outcome = match tokio::time::timeout(
    PROBE_TIMEOUT,
    service.embed(
      &probe.workspace_id,
      &probe.fingerprint,
      vec!["health".to_string()],
      "RETRIEVAL_DOCUMENT",
    ),
  )
  .await
  {
    Ok(Ok(vectors)) if vectors.len() == 1 => {
      service.complete_probe(probe).await?;
      service.wake();
      WorkOutcome::Processed
    }
    result => {
      let (code, fanout_peers) = match result {
        Ok(Err(error)) => (
          error.code(),
          !matches!(
            &error, EmbeddingProviderError::Unavailable(message) if message == "embedding_space_changed"
          ),
        ),
        Err(_) => {
          service.telemetry.add(&service.telemetry.timeouts, 1);
          ("provider_unavailable", true)
        }
        Ok(Ok(_)) => ("provider_unavailable", true),
      };
      service.fail_probe(probe, code, fanout_peers).await?;
      service.telemetry.add(&service.telemetry.index_failures, 1);
      if probe.route_source == "managed" && fanout_peers && shared_cooldown_error(code) {
        service.signals.managed_failure();
      }
      WorkOutcome::Backoff
    }
  };
  *active_probe = None;
  Ok(outcome)
}

fn shared_cooldown_error(code: &str) -> bool {
  matches!(code, "provider_rate_limited" | "provider_unavailable")
}

async fn process_projection(
  service: &EmbeddingService,
  owner: &str,
  active_claim: &mut Option<ProjectionClaim>,
) -> RuntimeResult<WorkOutcome> {
  let metric = service.telemetry.measure(Stage::Claim);
  *active_claim = service.claim(owner).await?;
  drop(metric);
  let Some(claim) = active_claim.as_ref() else {
    return Ok(WorkOutcome::Idle);
  };
  service.wake();
  let _slot = service.telemetry.active();
  let failure = match materialize(service, claim).await {
    Ok(chunks) => {
      let _metric = service.telemetry.measure(Stage::Commit);
      match service.commit(claim, &chunks).await {
        Ok(_) => {
          service.telemetry.add(&service.telemetry.documents, 1);
          service.telemetry.add(&service.telemetry.chunks, chunks.len() as u64);
          if claim.index_route_source == "managed" {
            service.signals.managed_success();
          }
          return Ok(WorkOutcome::Processed);
        }
        Err(_) if claim.lease_until <= chrono::Utc::now() => failure("lease_expired", None),
        Err(error) => failure("commit_failed", Some(error.to_string())),
      }
    }
    Err(failure) => failure,
  };
  let counter = match failure.class {
    FailureClass::RetryableIndex => &service.telemetry.index_failures,
    FailureClass::RetryableProjection => &service.telemetry.projection_failures,
    FailureClass::Terminal => &service.telemetry.terminal_failures,
  };
  service.telemetry.add(counter, 1);
  let backoff = failure.class == FailureClass::RetryableIndex;
  if backoff
    && claim.index_route_source == "managed"
    && shared_cooldown_error(failure.code)
    && failure.detail.as_deref() != Some("embedding_space_changed")
  {
    service.signals.managed_failure();
  }
  service.fail(claim, failure).await?;
  Ok(if backoff {
    WorkOutcome::Backoff
  } else {
    WorkOutcome::Processed
  })
}

async fn materialize(
  service: &EmbeddingService,
  claim: &ProjectionClaim,
) -> Result<Vec<MaterializedChunk>, EmbeddingFailure> {
  let materialize_metric = service.telemetry.measure(Stage::Materialize);
  if claim.lease_until <= chrono::Utc::now() {
    return Err(failure("lease_expired", None));
  }
  let limits = provider_limits(&claim.index_provider, &claim.index_model_id);
  let (contents, token_counts, locators) = if claim.source_kind == "document" {
    let projection: crate::runtime::types::DocumentEmbeddingProjectionInput = serde_json::from_str(
      claim
        .document_projection
        .as_deref()
        .ok_or_else(|| failure("document_projection_missing", None))?,
    )
    .map_err(|_| failure("document_projection_invalid", None))?;
    if let Some(reason) = projection.skip_reason {
      return Err(failure("document_projection_skipped", Some(reason)));
    }
    let mut contents = Vec::with_capacity(projection.units.len());
    let mut token_counts = Vec::with_capacity(projection.units.len());
    let mut locators = Vec::with_capacity(projection.units.len());
    let mut source_bytes = 0usize;
    for unit in projection.units {
      let content = crate::utils::clean_content(&unit.text);
      if content.trim().is_empty() {
        continue;
      }
      source_bytes = source_bytes.saturating_add(content.len());
      if source_bytes > MAX_TEXT_BYTES || source_bytes / 4 > MAX_TOKENS {
        return Err(failure("resource_exceeded", None));
      }
      let locator = ChunkLocator::Document {
        doc_id: projection.doc_id.clone(),
        unit_id: unit.unit_id,
        visibility: unit.visibility,
        block_id: unit.block_id,
        element_id: unit.element_id,
        frame_id: unit.frame_id,
      };
      for (piece, tokens) in split_content_to_token_limit(content, limits.max_chunk_tokens) {
        if contents.len() >= MAX_CHUNKS {
          return Err(failure("resource_exceeded", None));
        }
        contents.push(piece);
        token_counts.push(tokens);
        locators.push(locator.clone());
      }
    }
    (contents, token_counts, locators)
  } else {
    let scope = claim
      .storage_scope
      .as_deref()
      .ok_or_else(|| failure("invalid_locator", None))?;
    let key = claim
      .storage_key
      .as_deref()
      .ok_or_else(|| failure("invalid_locator", None))?;
    let locator = ObjectLocator::new(
      StorageScope::parse(scope).map_err(|_| failure("invalid_locator", None))?,
      ObjectKey::new(key).map_err(|_| failure("invalid_locator", None))?,
    );
    let storage = service
      .object_storage()
      .map_err(|_| failure("storage_unavailable", None))?;
    let permit = crate::runtime::HEAVY_PARSE_SEMAPHORE
      .acquire()
      .await
      .expect("heavy parse semaphore stays open");
    let object = storage
      .get_limited(&locator, MAX_INPUT_BYTES)
      .await
      .map_err(|error| match error {
        RuntimeError::InvalidInput(message) if message == "resource_exceeded" => failure("resource_exceeded", None),
        _ => failure("storage_unavailable", None),
      })?
      .ok_or_else(|| failure("object_not_found", None))?;
    let revision = URL_SAFE_NO_PAD.encode(Sha256::digest(&object.body));
    if revision != claim.content_revision {
      return Err(failure("object_changed", None));
    }
    let file_name = claim
      .file_name
      .clone()
      .or_else(|| claim.mime_type.as_deref().map(extraction_file_name))
      .unwrap_or_else(|| claim.source_key.clone());
    let body = object.body;
    let parsed = tokio::time::timeout(
      Duration::from_secs(120),
      crate::blocking::spawn(permit, move || {
        let parsed = Doc::new(&file_name, &body);
        let bytes = body.len();
        drop(body);
        crate::runtime::collect_parse_memory(bytes);
        parsed
      }),
    )
    .await
    .map_err(|_| failure("resource_exceeded", None))?
    .map_err(|_| failure("extract_failed", None))?
    .map_err(|_| failure("unsupported_format", None))?;
    let artifact_id = uuid::Uuid::parse_str(&claim.source_key).map_err(|_| failure("invalid_locator", None))?;
    let mut contents = Vec::with_capacity(parsed.chunks.len());
    let mut token_counts = Vec::with_capacity(parsed.chunks.len());
    let mut locators = Vec::with_capacity(parsed.chunks.len());
    let mut source_bytes = 0usize;
    for chunk in parsed.chunks {
      let content = crate::utils::clean_content(&chunk.content);
      if content.trim().is_empty() {
        continue;
      }
      source_bytes = source_bytes.saturating_add(content.len());
      if source_bytes > MAX_TEXT_BYTES || source_bytes / 4 > MAX_TOKENS {
        return Err(failure("resource_exceeded", None));
      }
      for (piece, tokens) in split_content_to_token_limit(content, limits.max_chunk_tokens) {
        if contents.len() >= MAX_CHUNKS {
          return Err(failure("resource_exceeded", None));
        }
        contents.push(piece);
        token_counts.push(tokens);
        locators.push(ChunkLocator::Artifact { artifact_id });
      }
    }
    (contents, token_counts, locators)
  };
  let bytes = contents.iter().map(String::len).sum::<usize>();
  if contents.is_empty() {
    return Err(failure("empty_content", None));
  }
  if contents.len() > MAX_CHUNKS || bytes > MAX_TEXT_BYTES || bytes / 4 > MAX_TOKENS {
    return Err(failure("resource_exceeded", None));
  }
  drop(materialize_metric);
  let _provider_metric = service.telemetry.measure(Stage::Provider);
  let mut vectors = Vec::with_capacity(contents.len());
  for range in plan_batches(&token_counts, limits.max_batch_items, limits.max_batch_tokens) {
    if claim.lease_until <= chrono::Utc::now() {
      return Err(failure("lease_expired", None));
    }
    let batch = contents[range.clone()].to_vec();
    let mut output = tokio::time::timeout(
      PROVIDER_TIMEOUT,
      service.embed(
        &claim.workspace_id,
        &claim.index_fingerprint,
        batch,
        "RETRIEVAL_DOCUMENT",
      ),
    )
    .await
    .map_err(|_| {
      service.telemetry.add(&service.telemetry.timeouts, 1);
      failure("provider_unavailable", Some("embedding provider timed out".to_string()))
    })?
    .map_err(|error| failure(error.code(), error.detail()))?;
    if output.len() != range.len() {
      return Err(failure("invalid_embedding_count", None));
    }
    vectors.append(&mut output);
  }
  contents
    .into_iter()
    .zip(vectors)
    .zip(locators)
    .enumerate()
    .map(|(index, ((content, embedding), locator))| {
      Ok(MaterializedChunk {
        index: index as i32,
        content,
        embedding,
        locator,
      })
    })
    .collect()
}

fn provider_limits(provider: &str, model_id: &str) -> ProviderEmbeddingLimits {
  if provider.eq_ignore_ascii_case("geminiVertex")
    || provider.eq_ignore_ascii_case("gemini_vertex")
    || provider.eq_ignore_ascii_case("vertex")
  {
    let normalized_model = model_id.rsplit('/').next().unwrap_or(model_id).trim();
    if normalized_model.eq_ignore_ascii_case("gemini-embedding-001") {
      VERTEX_GEMINI_EMBEDDING_001_LIMITS
    } else {
      VERTEX_EMBEDDING_LIMITS
    }
  } else if provider.eq_ignore_ascii_case("gemini") || provider.eq_ignore_ascii_case("gemini_api") {
    GEMINI_EMBEDDING_LIMITS
  } else {
    OPENAI_EMBEDDING_LIMITS
  }
}

fn split_content_to_token_limit(content: String, max_tokens: usize) -> Vec<(String, usize)> {
  if content.trim().is_empty() || max_tokens == 0 {
    return Vec::new();
  }
  if content.len() <= max_tokens {
    let trimmed = content.trim();
    if trimmed.len() == content.len() {
      let bound = content.len();
      return vec![(content, bound)];
    }
    let trimmed = trimmed.to_string();
    let bound = trimmed.len();
    return vec![(trimmed, bound)];
  }

  let bpe = tiktoken_rs::cl100k_base_singleton();
  let mut chunks: Vec<(String, usize)> = Vec::new();
  let mut pending_start: Option<usize> = None;
  let mut pending_end = 0usize;
  let mut pending_tokens = 0usize;

  let flush_pending = |chunks: &mut Vec<(String, usize)>,
                       pending_start: &mut Option<usize>,
                       pending_end: &mut usize,
                       pending_tokens: &mut usize| {
    if let Some(start) = pending_start.take() {
      let slice = content[start..*pending_end].trim();
      if !slice.is_empty() {
        let tokens = bpe.encode_ordinary(slice);
        if tokens.len() <= max_tokens {
          chunks.push((slice.to_string(), tokens.len().max(1)));
        } else {
          chunks.extend(split_window_by_tokens(bpe, slice, tokens, max_tokens));
        }
      }
      *pending_end = 0;
      *pending_tokens = 0;
    }
  };

  let mut cursor = 0usize;
  while cursor < content.len() {
    let window_end = next_window_end(&content, cursor, MAX_TOKENIZER_WINDOW_BYTES);
    let window = &content[cursor..window_end];

    if has_long_unbroken_run(window, MAX_UNBROKEN_TOKENIZE_BYTES) {
      flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
      let byte_limit = max_tokens.min(MAX_TOKENIZER_WINDOW_BYTES);
      chunks.extend(split_by_char_bytes(window, byte_limit));
      cursor = window_end;
      continue;
    }

    let tokens = bpe.encode_ordinary(window);
    if tokens.len() <= max_tokens {
      let piece_tokens = tokens.len();
      if pending_start.is_some() {
        if pending_tokens.saturating_add(piece_tokens) <= max_tokens {
          pending_end = window_end;
          pending_tokens = pending_tokens.saturating_add(piece_tokens);
          cursor = window_end;
          continue;
        }
        flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
      }
      pending_start = Some(cursor);
      pending_end = window_end;
      pending_tokens = piece_tokens;
      cursor = window_end;
      continue;
    }

    flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
    chunks.extend(split_window_by_tokens(bpe, window, tokens, max_tokens));
    cursor = window_end;
  }

  flush_pending(&mut chunks, &mut pending_start, &mut pending_end, &mut pending_tokens);
  chunks
}

fn next_window_end(content: &str, start: usize, max_bytes: usize) -> usize {
  let limit = (start + max_bytes).min(content.len());
  if limit >= content.len() {
    return content.len();
  }
  let mut end = limit;
  while end > start && !content.is_char_boundary(end) {
    end -= 1;
  }
  if end == start {
    return content[start..]
      .chars()
      .next()
      .map_or(content.len(), |ch| start + ch.len_utf8());
  }
  let min_break = start + (end - start) / 2;
  let window = &content[start..end];
  if let Some(rel) = window.rfind(char::is_whitespace) {
    let ch_len = window[rel..].chars().next().map_or(1, char::len_utf8);
    let candidate = start + rel + ch_len;
    if candidate >= min_break {
      return candidate;
    }
  }
  if let Some(rel) = window.rfind(|ch: char| !ch.is_alphanumeric()) {
    let ch_len = window[rel..].chars().next().map_or(1, char::len_utf8);
    let candidate = start + rel + ch_len;
    if candidate >= min_break {
      return candidate;
    }
  }
  end
}

fn has_long_unbroken_run(text: &str, max_run_bytes: usize) -> bool {
  #[derive(Clone, Copy, PartialEq, Eq)]
  enum CharClass {
    Whitespace,
    Alphanumeric,
    Other,
  }
  let mut current_class = None;
  let mut run = 0usize;
  for ch in text.chars() {
    let class = if ch.is_whitespace() {
      CharClass::Whitespace
    } else if ch.is_alphanumeric() {
      CharClass::Alphanumeric
    } else {
      CharClass::Other
    };
    if current_class == Some(class) {
      run += ch.len_utf8();
    } else {
      current_class = Some(class);
      run = ch.len_utf8();
    }
    if run > max_run_bytes {
      return true;
    }
  }
  false
}

fn split_window_by_tokens(
  bpe: &tiktoken_rs::CoreBPE,
  window: &str,
  tokens: Vec<tiktoken_rs::Rank>,
  max_tokens: usize,
) -> Vec<(String, usize)> {
  let token_count = tokens.len();
  let mut byte_offsets = Vec::with_capacity(token_count + 1);
  byte_offsets.push(0usize);
  let mut offset = 0usize;
  for token_bytes in bpe._decode_native_and_split(tokens) {
    offset += token_bytes.len();
    byte_offsets.push(offset);
  }
  if offset != window.len() {
    return split_by_char_bytes(window, max_tokens);
  }

  let lookback = (max_tokens / 8).min(64);
  let mut chunks = Vec::new();
  let mut start = 0usize;
  while start < token_count {
    let mut end = (start + max_tokens).min(token_count);
    while end > start && !window.is_char_boundary(byte_offsets[end]) {
      end -= 1;
    }
    if end == start {
      end = (start + 1..=token_count)
        .find(|&index| window.is_char_boundary(byte_offsets[index]))
        .unwrap_or(token_count);
    } else if end < token_count && lookback > 0 {
      let min_break = end.saturating_sub(lookback).max(start + 1);
      if let Some(break_idx) = (min_break..=end).rev().find(|&index| {
        window.is_char_boundary(byte_offsets[index])
          && window[..byte_offsets[index]]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace)
      }) {
        end = break_idx;
      }
    }
    let mut slice = window[byte_offsets[start]..byte_offsets[end]].trim();
    let mut actual_tokens = bpe.encode_ordinary(slice).len();
    while actual_tokens > max_tokens && end > start + 1 {
      end = end.saturating_sub(actual_tokens - max_tokens).max(start + 1);
      while end > start && !window.is_char_boundary(byte_offsets[end]) {
        end -= 1;
      }
      if end == start {
        break;
      }
      slice = window[byte_offsets[start]..byte_offsets[end]].trim();
      actual_tokens = bpe.encode_ordinary(slice).len();
    }
    if !slice.is_empty() {
      chunks.push((slice.to_string(), actual_tokens.max(1)));
    }
    start = end;
  }
  chunks
}

fn split_by_char_bytes(content: &str, max_bytes: usize) -> Vec<(String, usize)> {
  let mut chunks = Vec::new();
  let mut start = 0usize;
  while start < content.len() {
    let mut end = (start + max_bytes).min(content.len());
    while end > start && !content.is_char_boundary(end) {
      end -= 1;
    }
    if end == start {
      end = content[start..]
        .chars()
        .next()
        .map_or(content.len(), |ch| start + ch.len_utf8());
    }
    let slice = content[start..end].trim();
    if !slice.is_empty() {
      chunks.push((slice.to_string(), slice.len()));
    }
    start = end;
  }
  chunks
}

fn plan_batches(token_counts: &[usize], max_items: usize, max_batch_tokens: usize) -> Vec<Range<usize>> {
  let mut batches = Vec::new();
  let mut start = 0usize;
  let max_items = max_items.max(1);
  while start < token_counts.len() {
    let mut end = start;
    let mut batch_tokens = 0usize;
    while end < token_counts.len() && end - start < max_items {
      let next_tokens = token_counts[end];
      if end > start && batch_tokens.saturating_add(next_tokens) > max_batch_tokens {
        break;
      }
      batch_tokens = batch_tokens.saturating_add(next_tokens);
      end += 1;
    }
    batches.push(start..end);
    start = end;
  }
  batches
}

fn failure(code: &'static str, detail: Option<String>) -> EmbeddingFailure {
  EmbeddingFailure {
    code,
    detail,
    class: failure_class(code),
  }
}

#[cfg(test)]
mod tests {
  use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
      Arc, RwLock,
      atomic::{AtomicU16, AtomicUsize, Ordering},
    },
    time::Instant,
  };

  use sqlx::PgPool;
  use zeroize::Zeroizing;

  use super::*;
  use crate::{
    llm::byok::{
      ByokEndpoint, ByokModelDeclaration, ByokProfileDefinition, CredentialEnvelopeKey, SensitiveCredential, server_aad,
    },
    runtime::{
      BackendRuntimeConfig, CopilotRuntimeConfig, Deployment,
      backend_runtime::{copilot::BackgroundEmbeddingProvider, embedding::EmbeddingTarget},
      config::CopilotByokRuntimeConfig,
      object_storage::ObjectStorageService,
      types::{
        DocumentEmbeddingProjectionInput, DocumentEmbeddingUnitInput, MatchEmbeddingCandidatesInput,
        ReadEmbeddingSourceContentInput, RuntimeRetrievalScope,
      },
    },
  };

  #[test]
  fn worker_settings_validate_production_and_test_enablement() {
    for (enabled, concurrency, paused, test, expected) in [
      (None, None, None, false, Some((4, false))),
      (None, None, None, true, Some((0, false))),
      (Some("true"), Some("16"), Some("1"), true, Some((16, true))),
      (Some("false"), Some("4"), None, false, Some((0, false))),
      (Some("0"), None, None, false, Some((0, false))),
      (None, Some("0"), None, false, Some((0, false))),
      (Some("invalid"), None, None, false, None),
      (None, Some("17"), None, false, None),
      (None, Some("-1"), None, false, None),
    ] {
      let settings = WorkerSettings::parse(enabled, concurrency, paused, test);
      assert_eq!(
        settings
          .ok()
          .map(|settings| (settings.concurrency, settings.cold_paused)),
        expected
      );
    }
  }

  #[test]
  fn worker_backoff_has_a_minimum_but_normal_work_has_no_retry_delay() {
    for (outcome, retry_secs, expected) in [
      (WorkOutcome::Processed, 0, None),
      (WorkOutcome::Idle, 0, None),
      (WorkOutcome::Backoff, 0, Some(IDLE_WAIT)),
      (WorkOutcome::Processed, 2, Some(IDLE_WAIT)),
      (WorkOutcome::Idle, 4, Some(Duration::from_secs(4))),
    ] {
      assert_eq!(outcome.retry_delay(retry_secs), expected);
    }
  }

  #[test]
  fn split_content_respects_token_limit_and_utf8_boundaries() {
    let bpe = tiktoken_rs::cl100k_base_singleton();
    let cases = [
      ("short ascii", "hello embedding world".to_string(), 7168usize, 1usize),
      (
        "oversized english block",
        "embedding token overflow test sentence ".repeat(2200),
        7168,
        2,
      ),
      (
        "oversized cjk and emoji",
        "测试超长中文内容与表情🚀🎉".repeat(600),
        1536,
        2,
      ),
      ("special token literal", "<|endoftext|>alpha ".repeat(1200), 1024, 2),
      ("unspaced token stream", "a1b2c3d4e5".repeat(2500), 1024, 2),
    ];
    for (name, input, limit, min_chunks) in cases {
      let chunks = split_content_to_token_limit(input, limit);
      assert!(
        chunks.len() >= min_chunks,
        "{name}: expected at least {min_chunks} chunks, got {}",
        chunks.len()
      );
      for (chunk, reported_tokens) in &chunks {
        assert!(!chunk.is_empty(), "{name}: empty chunk");
        let actual_tokens = bpe.encode_ordinary(chunk).len();
        assert!(
          actual_tokens <= limit,
          "{name}: chunk exceeded limit ({actual_tokens} > {limit})"
        );
        assert!(*reported_tokens > 0, "{name}: zero token estimate");
      }
    }

    // Long numbered input splits without overlap duplication or dropped
    // markers.
    let numbered = (0..2200)
      .map(|i| format!("marker-{i:04} sentence "))
      .collect::<String>();
    let numbered_chunks = split_content_to_token_limit(numbered, 1536);
    assert!(numbered_chunks.len() >= 2);
    let joined = numbered_chunks
      .iter()
      .map(|(chunk, _)| chunk.as_str())
      .collect::<Vec<_>>()
      .join("\n");
    for i in 0..2200 {
      let marker = format!("marker-{i:04}");
      assert_eq!(
        joined.matches(&marker).count(),
        1,
        "marker {marker} must appear once without overlap"
      );
    }

    // 1 MiB unbroken alphabetic input completes quickly without quadratic BPE
    // stall.
    let unbroken = "a".repeat(1024 * 1024);
    let started = Instant::now();
    let unbroken_chunks = split_content_to_token_limit(unbroken, 1536);
    let elapsed = started.elapsed();
    assert!(
      elapsed < Duration::from_secs(2),
      "1 MiB unbroken input took too long: {elapsed:?}"
    );
    assert!(unbroken_chunks.len() >= 2);
    assert_eq!(
      unbroken_chunks.iter().map(|(chunk, _)| chunk.len()).sum::<usize>(),
      1024 * 1024
    );
    for (chunk, reported_tokens) in &unbroken_chunks {
      assert!(chunk.len() <= 1536);
      assert!(*reported_tokens <= 1536);
    }
    assert!(bpe.encode_ordinary(&unbroken_chunks[0].0).len() <= 1536);

    for (provider, model_id, expected) in [
      ("openai", "text-embedding-3-small", OPENAI_EMBEDDING_LIMITS),
      ("OPENAI", "text-embedding-3-large", OPENAI_EMBEDDING_LIMITS),
      ("cloudflareWorkersAi", "@cf/baai/bge-m3", OPENAI_EMBEDDING_LIMITS),
      ("gemini", "gemini-embedding-001", GEMINI_EMBEDDING_LIMITS),
      ("gemini_api", "gemini-embedding-001", GEMINI_EMBEDDING_LIMITS),
      ("geminiVertex", "text-embedding-005", VERTEX_EMBEDDING_LIMITS),
      (
        "gemini_vertex",
        "text-multilingual-embedding-002",
        VERTEX_EMBEDDING_LIMITS,
      ),
      ("vertex", "text-embedding-004", VERTEX_EMBEDDING_LIMITS),
      (
        "geminiVertex",
        "gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      (
        "gemini_vertex",
        "models/gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      (
        "vertex",
        "publishers/google/models/gemini-embedding-001",
        VERTEX_GEMINI_EMBEDDING_001_LIMITS,
      ),
      ("vertex", "GEMINI-EMBEDDING-001", VERTEX_GEMINI_EMBEDDING_001_LIMITS),
    ] {
      assert_eq!(provider_limits(provider, model_id), expected, "{provider}/{model_id}");
    }
  }

  #[test]
  fn plan_batches_respects_item_and_token_budgets() {
    let vertex = provider_limits("geminiVertex", "text-embedding-005");
    let vertex_gemini = provider_limits("geminiVertex", "gemini-embedding-001");
    let gemini = provider_limits("gemini", "gemini-embedding-001");
    let openai = provider_limits("openai", "text-embedding-3-small");
    let cases = [
      ("empty", vec![], openai.max_batch_items, openai.max_batch_tokens, vec![]),
      (
        "item cap",
        vec![100, 200, 300],
        2,
        openai.max_batch_tokens,
        vec![0..2, 2..3],
      ),
      (
        "openai token cap",
        vec![7_000; 60],
        openai.max_batch_items,
        openai.max_batch_tokens,
        vec![0..28, 28..56, 56..60],
      ),
      (
        "openai mixed",
        vec![120_000, 120_000, 50_000, 50_000],
        openai.max_batch_items,
        openai.max_batch_tokens,
        vec![0..1, 1..3, 3..4],
      ),
      (
        "vertex 20k request token cap with margin",
        vec![vertex.max_chunk_tokens; 14],
        vertex.max_batch_items,
        vertex.max_batch_tokens,
        vec![0..9, 9..14],
      ),
      (
        "vertex gemini-embedding-001 single-item cap",
        vec![100, 200, 300],
        vertex_gemini.max_batch_items,
        vertex_gemini.max_batch_tokens,
        vec![0..1, 1..2, 2..3],
      ),
      (
        "gemini batchEmbedContents 100-item cap",
        vec![50; 101],
        gemini.max_batch_items,
        gemini.max_batch_tokens,
        vec![0..100, 100..101],
      ),
      (
        "gemini batch token cap",
        vec![gemini.max_chunk_tokens; 70],
        gemini.max_batch_items,
        gemini.max_batch_tokens,
        vec![0..65, 65..70],
      ),
    ];
    for (name, counts, max_items, max_tokens, expected) in cases {
      let batches = plan_batches(&counts, max_items, max_tokens);
      assert_eq!(batches, expected, "{name}");
      for range in batches {
        assert!(range.len() <= max_items, "{name}: batch exceeded item cap");
        let batch_tokens: usize = counts[range].iter().sum();
        assert!(
          batch_tokens <= max_tokens || counts.iter().any(|&count| count > max_tokens),
          "{name}: batch exceeded token cap ({batch_tokens} > {max_tokens})"
        );
      }
    }
  }

  fn read_inputs(stream: &mut TcpStream) -> Option<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Request {
      input: Vec<String>,
    }
    let mut reader = BufReader::new(stream);
    let mut length = None;
    let mut header = String::new();
    loop {
      header.clear();
      if reader.read_line(&mut header).ok()? == 0 {
        return None;
      }
      if header == "\r\n" {
        break;
      }
      if let Some((key, value)) = header.split_once(':')
        && key.eq_ignore_ascii_case("content-length")
      {
        length = value.trim().parse().ok();
      }
    }
    let mut body = vec![0; length?];
    reader.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice::<Request>(&body).unwrap().input)
  }

  type ResponseGate = Arc<std::sync::Mutex<Option<(bool, tokio::sync::oneshot::Receiver<()>)>>>;

  struct MockEmbeddingServer {
    gate: ResponseGate,
    endpoint_url: String,
    max_input_tokens: Arc<AtomicUsize>,
    forced_status: Arc<AtomicU16>,
    ok_calls: Arc<AtomicUsize>,
    bad_calls: Arc<AtomicUsize>,
    probe_calls: Arc<AtomicUsize>,
  }

  impl MockEmbeddingServer {
    fn hold_response(&self, probe: bool) -> tokio::sync::oneshot::Sender<()> {
      let (send, receive) = tokio::sync::oneshot::channel();
      *self.gate.lock().unwrap() = Some((probe, receive));
      send
    }

    fn start(max_input_tokens: usize) -> Self {
      let gate: ResponseGate = Default::default();
      let response_gate = gate.clone();
      let listener = TcpListener::bind("127.0.0.1:0").unwrap();
      let addr = listener.local_addr().unwrap();
      let max_input = Arc::new(AtomicUsize::new(max_input_tokens));
      let forced_status = Arc::new(AtomicU16::new(0));
      let ok_calls = Arc::new(AtomicUsize::new(0));
      let bad_calls = Arc::new(AtomicUsize::new(0));
      let probe_calls = Arc::new(AtomicUsize::new(0));
      let max_c = Arc::clone(&max_input);
      let forced_c = Arc::clone(&forced_status);
      let ok_c = Arc::clone(&ok_calls);
      let bad_c = Arc::clone(&bad_calls);
      let probe_c = Arc::clone(&probe_calls);
      std::thread::spawn(move || {
        let bpe = tiktoken_rs::cl100k_base_singleton();
        for mut stream in listener.incoming().flatten() {
          let Some(inputs) = read_inputs(&mut stream) else {
            continue;
          };
          let is_probe = inputs.len() == 1 && inputs[0] == "health";
          if is_probe {
            probe_c.fetch_add(1, Ordering::SeqCst);
          }
          let blocked = {
            let mut gate = response_gate.lock().unwrap();
            gate.take_if(|(probe, _)| *probe == is_probe)
          };
          if let Some((_, blocked)) = blocked {
            let _ = blocked.blocking_recv();
          }
          let forced = forced_c.load(Ordering::SeqCst);
          let limit = max_c.load(Ordering::SeqCst);
          let max_seen = inputs
            .iter()
            .map(|text| bpe.encode_ordinary(text).len())
            .max()
            .unwrap_or(0);
          let (status, resp_body) = if !is_probe && forced != 0 {
            bad_c.fetch_add(1, Ordering::SeqCst);
            let reason = match forced {
              400 => "400 Bad Request",
              401 => "401 Unauthorized",
              429 => "429 Too Many Requests",
              _ => "500 Internal Server Error",
            };
            (
              reason,
              serde_json::json!({ "error": { "message": format!("forced status {forced}") } }).to_string(),
            )
          } else if max_seen > limit {
            bad_c.fetch_add(1, Ordering::SeqCst);
            (
              "400 Bad Request",
              serde_json::json!({
                "error": {
                  "message": format!("This model's maximum context length is {limit} tokens, however you requested {max_seen} tokens."),
                  "type": "invalid_request_error"
                }
              })
              .to_string(),
            )
          } else {
            ok_c.fetch_add(1, Ordering::SeqCst);
            let data: Vec<_> = inputs
              .iter()
              .enumerate()
              .map(|(index, _)| serde_json::json!({ "index": index, "embedding": vec![0.01f32; 1024] }))
              .collect();
            (
              "200 OK",
              serde_json::json!({ "model": "text-embedding-3-small", "data": data }).to_string(),
            )
          };
          let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: \
             close\r\n\r\n{resp_body}",
            resp_body.len()
          );
          let _ = stream.write_all(response.as_bytes());
        }
      });
      Self {
        gate,
        endpoint_url: format!("http://{addr}/v1"),
        max_input_tokens: max_input,
        forced_status,
        ok_calls,
        bad_calls,
        probe_calls,
      }
    }
  }

  async fn byok_workspace(pool: &PgPool, server: &MockEmbeddingServer) -> (String, String) {
    let root_key = crate::entitlement::tests::TEST_PRIVATE_KEY;
    let workspace_id = format!("rust-test-worker-{}", Uuid::new_v4());
    let profile_id = format!("profile-{}", Uuid::new_v4());
    let key = CredentialEnvelopeKey::derive(root_key.as_bytes()).unwrap();
    let definition = ByokProfileDefinition {
      endpoint: ByokEndpoint::OpenAiCompatible {
        url: server.endpoint_url.clone(),
        dialect: llm_adapter::target::OpenAiDialect::ChatCompletions,
      },
      models: vec![ByokModelDeclaration {
        model_id: "text-embedding-3-small".into(),
        enabled: true,
        capabilities: vec![llm_adapter::capability::DeclaredModelCapability {
          input: vec![llm_adapter::capability::ModelInput::Text],
          output: vec![llm_adapter::capability::ModelOutput::Embedding],
          features: vec![],
          attachment_kinds: vec![],
          attachment_sources: vec![],
        }],
      }],
    };
    let aad = server_aad(&workspace_id, &profile_id, "openai", definition.endpoint_identity());
    let encrypted = key
      .encrypt(&SensitiveCredential::new(b"sk-test-fixture"), &aad)
      .unwrap();

    let owner_id = Uuid::new_v4().to_string();
    let mut claims = crate::license_v2::tests::sample_pro_v2_claims(&workspace_id);
    claims.license_id = Uuid::new_v4().to_string();
    claims.issued_at = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    claims.not_before.clone_from(&claims.issued_at);
    claims.expires_at = None;
    claims.recurring = Some("lifetime".into());
    let signed_payload = crate::license_v2::tests::sign_v2(claims.clone());
    sqlx::query(
      "WITH workspace AS (INSERT INTO workspaces(id,enable_doc_embedding) VALUES($1,true)),
      owner AS (INSERT INTO users(id,email,name) VALUES($2,$2 || '@example.com','Embedding Test')),
      member AS (INSERT INTO workspace_members(id,workspace_id,user_id,role,state)
        VALUES(gen_random_uuid()::text,$1,$2,'owner','active')),
      entitlement AS (INSERT INTO \
       entitlements(id,target_type,target_id,source,subject_id,plan,status,quantity,signed_payload)
        VALUES(gen_random_uuid()::text,'workspace',$1,'selfhost_license',$3,'selfhost_team','active',$4,$5))
      INSERT INTO \
       ai_workspace_byok_configs(id,workspace_id,provider,name,encrypted_api_key,definition,enabled,sort_order,\
       updated_at)
        VALUES($6,$1,'openai','test-openai',$7,$8,true,0,now())",
    )
    .bind(&workspace_id)
    .bind(&owner_id)
    .bind(&claims.license_id)
    .bind(claims.limits.seat_limit)
    .bind(signed_payload)
    .bind(&profile_id)
    .bind(&encrypted)
    .bind(serde_json::to_value(&definition).unwrap())
    .execute(pool)
    .await
    .unwrap();

    (workspace_id, owner_id)
  }

  async fn target_for(provider: &BackgroundEmbeddingProvider, workspace: &str) -> EmbeddingTarget {
    let route = provider.target(workspace).await.unwrap();
    EmbeddingTarget {
      fingerprint: route.fingerprint,
      route_source: route.route_source.to_string(),
      provider: route.provider,
      model_id: route.model_id,
      endpoint_fingerprint: route.endpoint_fingerprint,
    }
  }

  fn projection(doc: &str, skip_reason: Option<&str>) -> DocumentEmbeddingProjectionInput {
    DocumentEmbeddingProjectionInput {
      doc_id: doc.into(),
      revision: "1000".into(),
      source_hash: "h".into(),
      skip_reason: skip_reason.map(str::to_owned),
      units: vec![],
    }
  }

  async fn queue_doc(
    pool: &PgPool,
    workspace: &str,
    index: Uuid,
    doc: &str,
    text: String,
    block: Option<&str>,
    priority: i32,
  ) -> Uuid {
    let source_id = Uuid::new_v4();
    let mut projection = projection(doc, None);
    projection.units.push(DocumentEmbeddingUnitInput {
      unit_id: format!("u-{}", doc.trim_start_matches("doc-")),
      visibility: "page".into(),
      text,
      block_id: block.map(str::to_owned),
      element_id: None,
      frame_id: None,
    });
    sqlx::query(
      "WITH source AS (
      INSERT INTO \
       embedding_sources(id,workspace_id,source_kind,source_key,content_revision,descriptor_revision,recipe_revision,\
       document_projection)
      VALUES($1,$2,'document',$3,'1000','h','document-projection-v1',$4) RETURNING id
    ) INSERT INTO embedding_projections(source_id,index_id,status,priority) SELECT id,$5,'pending',$6 FROM source",
    )
    .bind(source_id)
    .bind(workspace)
    .bind(doc)
    .bind(serde_json::to_value(projection).unwrap())
    .bind(index)
    .bind(priority)
    .execute(pool)
    .await
    .unwrap();
    source_id
  }

  async fn tick(service: &EmbeddingService) -> WorkOutcome {
    let probe = process_probe(service, "test-probe", &mut None).await.unwrap();
    let work = process_projection(service, "test-slot", &mut None).await.unwrap();
    match (probe, work) {
      (WorkOutcome::Backoff, _) | (_, WorkOutcome::Backoff) => WorkOutcome::Backoff,
      (WorkOutcome::Processed, _) | (_, WorkOutcome::Processed) => WorkOutcome::Processed,
      _ => WorkOutcome::Idle,
    }
  }

  async fn wait_for_test(mut check: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
      while !check().await {
        tokio::time::sleep(Duration::from_millis(10)).await;
      }
    })
    .await
    .unwrap();
  }

  async fn cleanup_workspace(pool: &PgPool, workspace: &str, owner: String) {
    for table in [
      "embedding_chunks",
      "embedding_sources",
      "embedding_workspace_states",
      "embedding_indexes",
      "snapshots",
    ] {
      sqlx::query(&format!("DELETE FROM {table} WHERE workspace_id=$1"))
        .bind(workspace)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM workspaces WHERE id=$1")
      .bind(workspace)
      .execute(pool)
      .await
      .unwrap();
    sqlx::query("DELETE FROM users WHERE id=$1")
      .bind(owner)
      .execute(pool)
      .await
      .unwrap();
  }

  #[tokio::test]
  async fn worker_handles_provider_failures_document_lifecycle_and_probe_scheduling() -> anyhow::Result<()> {
    let Ok(database_url) = std::env::var("DATABASE_URL") else {
      return Ok(());
    };
    let _guard = crate::runtime::migrations::EMBEDDING_TEST_LOCK.lock().await;
    let pool = PgPool::connect(&database_url).await?;
    assert!(crate::runtime::migrations::migrate_all_tables(&pool).await?.enabled);

    let server = MockEmbeddingServer::start(8192);
    let (workspace_id, owner_id) = byok_workspace(&pool, &server).await;
    let root_key = crate::entitlement::tests::TEST_PRIVATE_KEY;
    let root = affine_doc_loader::add_doc_to_root_doc(Vec::new(), "doc-oversized", None).unwrap();
    sqlx::query("INSERT INTO snapshots(workspace_id, guid, blob, updated_at) VALUES($1, $1, $2, now())")
      .bind(&workspace_id)
      .bind(root)
      .execute(&pool)
      .await?;
    let config = BackendRuntimeConfig {
      database_url: database_url.clone(),
      auth: Default::default(),
      invite_quota: Default::default(),
      private_key: Arc::new(Zeroizing::new(root_key.to_string())),
      deployment: Deployment::SelfHosted,
      copilot: CopilotRuntimeConfig {
        enabled: true,
        byok: CopilotByokRuntimeConfig {
          enabled: true,
          allowed_providers: vec!["openai".into()],
          allow_custom_endpoint: true,
          allow_private_endpoint: true,
          keyring: Some(format!(
            "byokring:v2:active=k2;k2={}",
            URL_SAFE_NO_PAD.encode([2_u8; 32])
          )),
        },
        providers: Default::default(),
        managed_routes: vec![],
      },
      search: Default::default(),
      redis: Default::default(),
      payment: Default::default(),
    };
    let provider = BackgroundEmbeddingProvider::new(
      pool.clone(),
      Arc::new(RwLock::new(Arc::new(config))),
      Arc::new(Default::default()),
    );
    let target = target_for(&provider, &workspace_id).await;
    let storage = Arc::new(ObjectStorageService::from_config_json("{}").unwrap());
    let service = EmbeddingService::new(pool.clone(), storage, provider);
    let state = service
      .sync_workspace(&workspace_id, true, Some(target.clone()))
      .await?;
    let index_id = state.active_index_id.unwrap();

    // 1. Oversized block (> 10,000 tokens) splits into <= 7168-token chunks and
    //    succeeds with 0 HTTP 400 errors.
    let oversized_text = (0..2100)
      .map(|i| format!("embedding token overflow marker-{i:04} sentence "))
      .collect::<String>();
    assert!(
      tiktoken_rs::cl100k_base_singleton()
        .encode_ordinary(&oversized_text)
        .len()
        > 10_000
    );
    let queue = |doc, text, block, priority| queue_doc(&pool, &workspace_id, index_id, doc, text, block, priority);
    let oversized_id = queue("doc-oversized", oversized_text, Some("b-oversized"), 2_000_000).await;

    assert_eq!(tick(&service).await, WorkOutcome::Processed);
    let oversized_state: (String, i32, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code FROM embedding_projections WHERE source_id=$1 AND index_id=$2",
    )
    .bind(oversized_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(oversized_state, ("ready".into(), 0, None));
    assert_eq!(server.bad_calls.load(Ordering::SeqCst), 0);
    let chunk_count: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM embedding_chunks WHERE source_id=$1 AND index_id=$2 AND unit_id='u-oversized'",
    )
    .bind(oversized_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await?;
    assert!(chunk_count >= 2, "oversized block must split into multiple chunks");

    // 2. Terminal HTTP 400 (e.g. smaller custom model limit) fails projection
    //    immediately without tripping index or retrying.
    server.max_input_tokens.store(50, Ordering::SeqCst);
    let rejected_id = queue(
      "doc-rejected",
      "model context limit exceeded word ".repeat(100),
      Some("b-rejected"),
      1_900_000,
    )
    .await;
    let bad_before = server.bad_calls.load(Ordering::SeqCst);
    tick(&service).await;
    let rejected_state: (String, i32, Option<String>, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code, last_error_detail FROM embedding_projections WHERE source_id=$1 \
       AND index_id=$2",
    )
    .bind(rejected_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rejected_state.0, "failed");
    assert_eq!(rejected_state.1, 1);
    assert_eq!(rejected_state.2.as_deref(), Some("provider_invalid_input"));
    assert_eq!(rejected_state.3.as_deref(), Some("upstream returned status 400"));
    let index_health: String = sqlx::query_scalar("SELECT health_status FROM embedding_indexes WHERE id=$1")
      .bind(index_id)
      .fetch_one(&pool)
      .await?;
    assert_eq!(index_health, "ready", "400 input error must not mark index unhealthy");
    assert_eq!(server.bad_calls.load(Ordering::SeqCst), bad_before + 1);
    assert!(super::super::claim_projection(&pool, "no-retry-check").await?.is_none());

    // 3. Repeated HTTP 500 on a poison-pill doc with healthy probe caps at 10
    //    attempts instead of looping forever.
    server.max_input_tokens.store(8192, Ordering::SeqCst);
    server.forced_status.store(500, Ordering::SeqCst);
    let poison_id = queue("doc-poison-500", "poison pill content".into(), None, 1_800_000).await;
    for _ in 0..10 {
      sqlx::query("UPDATE embedding_indexes SET next_probe_at = now() - interval '1 second' WHERE id = $1")
        .bind(index_id)
        .execute(&pool)
        .await?;
      tick(&service).await;
      tick(&service).await;
    }
    let poison_state: (String, i32, Option<String>) = sqlx::query_as(
      "SELECT status, attempt_count, last_error_code FROM embedding_projections WHERE source_id=$1 AND index_id=$2",
    )
    .bind(poison_id)
    .bind(index_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(poison_state, ("failed".into(), 10, Some("provider_unavailable".into())));

    // 4. HTTP 401 and 429 preserve attempt_count=0 and put the index into
    //    retry_wait with the right error code.
    let retryable_id = queue("doc-rate-limited", "retryable content".into(), None, 1_700_000).await;
    for (status_code, expected_code, active_lease) in [
      (401u16, "provider_unauthorized", false),
      (429u16, "provider_rate_limited", true),
    ] {
      sqlx::query(
        "UPDATE embedding_indexes SET health_status='ready',next_probe_at=NULL,
         route_source=CASE WHEN $2 THEN 'managed' ELSE 'byok' END,
         probe_lease_owner='test-probe',probe_lease_until=now()+CASE WHEN $2 THEN interval '1 hour' ELSE interval '-1 \
         hour' END
         WHERE id=$1",
      )
      .bind(index_id)
      .bind(active_lease)
      .execute(&pool)
      .await?;
      server.forced_status.store(status_code, Ordering::SeqCst);
      assert_eq!(tick(&service).await, WorkOutcome::Backoff);
      assert_eq!(!service.signals.managed_wait().is_zero(), status_code == 429);
      let row = sqlx::query_as::<
        _,
        (
          String,
          i32,
          Option<String>,
          String,
          Option<String>,
          Option<String>,
          bool,
        ),
      >(
        "SELECT projection.status, projection.attempt_count, projection.last_error_code, index.health_status, \
         index.last_error_code,index.probe_lease_owner,index.probe_lease_until IS NOT NULL
         FROM embedding_projections projection JOIN embedding_indexes index ON index.id=projection.index_id WHERE \
         projection.source_id=$1 AND projection.index_id=$2",
      )
      .bind(retryable_id)
      .bind(index_id)
      .fetch_one(&pool)
      .await?;
      assert_eq!(
        row,
        (
          "pending".into(),
          0,
          Some(expected_code.into()),
          "retry_wait".into(),
          Some(expected_code.into()),
          active_lease.then(|| "test-probe".into()),
          active_lease
        )
      );
    }
    server.forced_status.store(0, Ordering::SeqCst);
    service.signals.managed_cooldown_until_ms.store(0, Ordering::Relaxed);
    sqlx::query(
      "UPDATE embedding_indexes SET health_status='ready',next_probe_at=NULL,
                 probe_lease_owner=NULL,probe_lease_until=NULL WHERE id=$1",
    )
    .bind(index_id)
    .execute(&pool)
    .await?;

    // 5. Ignored docs are skipped by claim_projection, workspace_candidates,
    //    read_source_content, document_readiness, and workspace_progress.
    sqlx::query("INSERT INTO ai_workspace_ignored_docs(workspace_id, doc_id) VALUES($1, 'doc-rate-limited')")
      .bind(&workspace_id)
      .execute(&pool)
      .await?;
    assert!(super::super::claim_projection(&pool, "ignored-check").await?.is_none());
    let readiness =
      super::super::source::document_readiness(&pool, &workspace_id, &[projection("doc-rate-limited", None)]).await?;
    assert_eq!(readiness, (0, 1));

    let retrieval = || RuntimeRetrievalScope {
      mode: "workspace".into(),
      required_doc_ids: vec![],
      required_artifact_ids: vec![],
      preferred_source_ids: vec![],
    };
    let candidates = async || {
      service
        .match_candidates(&MatchEmbeddingCandidatesInput {
          request_id: None,
          workspace_id: workspace_id.clone(),
          query: "overflow".into(),
          source_kind: "document".into(),
          retrieval: retrieval(),
          limit: Some(5),
        })
        .await
    };
    let read = async |max_chars, cursor| {
      service
        .read_source_content(&ReadEmbeddingSourceContentInput {
          workspace_id: workspace_id.clone(),
          source_kind: "document".into(),
          source_key: "doc-oversized".into(),
          retrieval: retrieval(),
          max_chars,
          cursor,
        })
        .await
    };
    // Verify doc-oversized is visible to match_candidates and
    // read_source_content before ignoring, and that read_source_content
    // reconstructs split chunks without overlap duplication.
    // Keep the mock provider and fingerprint the same while testing persisted
    // route state.
    for (route, status) in [("byok", "ready"), ("managed", "pending")] {
      sqlx::query("UPDATE embedding_indexes SET route_source=$2,health_status=$3 WHERE id=$1")
        .bind(index_id)
        .bind(route)
        .bind(status)
        .execute(&pool)
        .await?;
      let matches = candidates().await?;
      assert!(
        matches.iter().any(|candidate| candidate.source_key == "doc-oversized"),
        "{route} {status}"
      );
    }
    let mut full_content = String::new();
    let mut cursor = None;
    loop {
      let page = read(Some(100_000), cursor).await?;
      if !full_content.is_empty() && !page.content.is_empty() {
        full_content.push('\n');
      }
      full_content.push_str(&page.content);
      if !page.truncated {
        break;
      }
      cursor = page.next_cursor;
      assert!(cursor.is_some());
    }
    for i in 0..2100 {
      let marker = format!("marker-{i:04}");
      assert_eq!(
        full_content.matches(&marker).count(),
        1,
        "read_source_content must return {marker} exactly once without overlap"
      );
    }

    // Now ignore doc-oversized and verify both workspace_candidates and
    // read_source_content filter it out.
    sqlx::query("INSERT INTO ai_workspace_ignored_docs(workspace_id, doc_id) VALUES($1, 'doc-oversized')")
      .bind(&workspace_id)
      .execute(&pool)
      .await?;
    assert!(candidates().await?.is_empty());
    let read_ignored = read(None, None).await;
    match read_ignored {
      Err(RuntimeError::InvalidInput(msg)) => assert_eq!(msg, "embedding_source_not_found"),
      Err(other) => panic!("expected embedding_source_not_found for ignored doc, got {other}"),
      Ok(_) => panic!("expected embedding_source_not_found for ignored doc, got Ok"),
    }
    // Un-ignore doc-oversized so it counts as 1 ready doc for progress
    // verification.
    sqlx::query("DELETE FROM ai_workspace_ignored_docs WHERE workspace_id=$1 AND doc_id='doc-oversized'")
      .bind(&workspace_id)
      .execute(&pool)
      .await?;

    // 6. Progress counts (#15979): add legacy_inactive, empty_document, and a
    //    pending doc.
    for (doc_key, skip_reason) in [
      ("doc-legacy-1", "legacy_inactive"),
      ("doc-legacy-2", "legacy_inactive"),
      ("doc-empty-1", "empty_document"),
    ] {
      sqlx::query(
        "WITH source AS (
          INSERT INTO embedding_sources(id,workspace_id,source_kind,source_key,content_revision,
            descriptor_revision,recipe_revision,document_projection)
          VALUES(gen_random_uuid(),$1,'document',$2,'1000','h','document-projection-v1',$3) RETURNING id
        ) INSERT INTO embedding_projections(source_id,index_id,status,last_error_code)
          SELECT id,$4,'failed',$5 FROM source",
      )
      .bind(&workspace_id)
      .bind(doc_key)
      .bind(serde_json::to_value(projection(doc_key, Some(skip_reason)))?)
      .bind(index_id)
      .bind(skip_reason)
      .execute(&pool)
      .await?;
    }
    // Right now: 1 ready (doc-oversized), 0 pending active, plus 2 failed
    // (rejected + poison), 3 skipped failed, 1 ignored pending -> progress must
    // be (1, 1) = Synced!
    assert_eq!(super::super::workspace_progress(&pool, &workspace_id).await?, (1, 1));

    let pending = queue("doc-active-pending", "fresh active document".into(), None, 1_600_000).await;
    let progress = || super::super::workspace_progress(&pool, &workspace_id);
    assert_eq!(progress().await?, (2, 1));
    assert_eq!(tick(&service).await, WorkOutcome::Processed);
    assert_eq!(progress().await?, (2, 2));

    let (second_workspace, second_owner) = byok_workspace(&pool, &server).await;
    let second_target = target_for(&service.provider, &second_workspace).await;
    let second = service
      .sync_workspace(&second_workspace, true, Some(second_target))
      .await?
      .active_index_id
      .unwrap();
    let probe_calls = || server.probe_calls.load(Ordering::SeqCst);
    let probes = probe_calls();
    sqlx::query(
      "INSERT INTO runtime_states(purpose,token_hash,payload,expires_at)
      VALUES('embedding:control','pause','{}',now()+interval '1 hour')",
    )
    .execute(&pool)
    .await?;
    let response = server.hold_response(true);
    let worker = start(
      service.clone(),
      WorkerSettings {
        concurrency: 2,
        cold_paused: false,
      },
      None,
    );
    assert!(service.claim_probe("paused").await?.is_none());
    assert!(service.claim("paused").await?.is_none());
    sqlx::query("DELETE FROM runtime_states WHERE purpose='embedding:control' AND token_hash='pause'")
      .execute(&pool)
      .await?;
    wait_for_test(async || probe_calls() > probes).await;
    service.wake_probe();
    tokio::task::yield_now().await;
    response.send(()).unwrap();
    let status = || {
      sqlx::query_scalar::<_, String>("SELECT health_status FROM embedding_indexes WHERE id=$1")
        .bind(second)
        .fetch_one(&pool)
    };
    wait_for_test(async || status().await.unwrap() == "ready").await;
    assert_eq!(probe_calls(), probes + 1);

    let response = server.hold_response(false);
    sqlx::query("UPDATE embedding_projections SET status='pending' WHERE source_id=$1 AND index_id=$2")
      .bind(pending)
      .bind(index_id)
      .execute(&pool)
      .await?;
    let sibling = queue_doc(
      &pool,
      &second_workspace,
      second,
      "parallel",
      "parallel document".into(),
      None,
      1_600_000,
    )
    .await;
    service.wake();
    let running = || {
      sqlx::query_scalar::<_, i64>(
        "SELECT count(DISTINCT lease_owner) FROM embedding_projections
      WHERE source_id=ANY($1) AND status='running'",
      )
      .bind([pending, sibling])
      .fetch_one(&pool)
    };
    wait_for_test(async || running().await.unwrap() == 2).await;
    worker.stop().await;
    let _ = response.send(());
    let released: i64 = sqlx::query_scalar(
      "SELECT count(*) FROM embedding_projections WHERE source_id=ANY($1)
      AND status='pending' AND lease_owner IS NULL AND lease_until IS NULL",
    )
    .bind([pending, sibling])
    .fetch_one(&pool)
    .await?;
    assert_eq!(released, 2);

    sqlx::query("UPDATE embedding_indexes SET health_status='pending' WHERE id=$1")
      .bind(second)
      .execute(&pool)
      .await?;
    let probes = probe_calls();
    let response = server.hold_response(true);
    let probe_worker = start(
      service.clone(),
      WorkerSettings {
        concurrency: 0,
        cold_paused: false,
      },
      None,
    );
    wait_for_test(async || probe_calls() > probes).await;
    probe_worker.stop().await;
    response.send(()).unwrap();
    let released: bool = sqlx::query_scalar(
      "SELECT probe_lease_owner IS NULL AND probe_lease_until IS NULL
      FROM embedding_indexes WHERE id=$1",
    )
    .bind(second)
    .fetch_one(&pool)
    .await?;
    assert!(released);
    assert_eq!(status().await?, "pending");
    cleanup_workspace(&pool, &second_workspace, second_owner).await;

    // 7. Switching to a new index marks skipped sources directly as failed (not
    //    pending) and disabled workspace reports (0, 0).
    let switched = service
      .sync_workspace(
        &workspace_id,
        true,
        Some(EmbeddingTarget {
          fingerprint: "switched-fingerprint".into(),
          route_source: "byok".into(),
          provider: "openai".into(),
          model_id: "text-embedding-3-large".into(),
          endpoint_fingerprint: "endpoint".into(),
        }),
      )
      .await?;
    let skipped_statuses: Vec<(String, Option<String>)> = sqlx::query_as(
      "SELECT projection.status, projection.last_error_code FROM embedding_projections projection JOIN \
       embedding_sources source ON source.id=projection.source_id WHERE projection.index_id=$1 AND source.source_key \
       IN ('doc-legacy-1','doc-legacy-2','doc-empty-1') ORDER BY source.source_key",
    )
    .bind(switched.active_index_id.unwrap())
    .fetch_all(&pool)
    .await?;
    assert_eq!(
      skipped_statuses,
      vec![
        ("failed".into(), Some("empty_document".into())),
        ("failed".into(), Some("legacy_inactive".into())),
        ("failed".into(), Some("legacy_inactive".into())),
      ]
    );
    service.sync_workspace(&workspace_id, false, None).await?;
    assert_eq!(super::super::workspace_progress(&pool, &workspace_id).await?, (0, 0));
    assert!(server.probe_calls.load(Ordering::SeqCst) >= 1);
    assert!(server.ok_calls.load(Ordering::SeqCst) >= 3);

    cleanup_workspace(&pool, &workspace_id, owner_id).await;
    Ok(())
  }
}

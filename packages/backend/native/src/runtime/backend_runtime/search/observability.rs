use std::{
  collections::VecDeque,
  sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
  },
  time::{Duration, Instant},
};

use serde_json::{Value, json};
use uuid::Uuid;

const SLIDING_WINDOW: Duration = Duration::from_secs(60);
const MAX_WINDOW_SAMPLES: usize = 1024;
const MAX_LOG_REASON_BYTES: usize = 256;

pub(super) fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> &str {
  if value.len() <= max_bytes {
    return value;
  }
  let mut end = max_bytes;
  while end > 0 && !value.is_char_boundary(end) {
    end -= 1;
  }
  &value[..end]
}

#[derive(Default)]
pub(super) struct StageTiming {
  count: AtomicU64,
  micros: AtomicU64,
}

impl StageTiming {
  pub(super) fn record(&self, elapsed: Duration) {
    self.count.fetch_add(1, Ordering::Relaxed);
    self
      .micros
      .fetch_add(elapsed.as_micros().min(u64::MAX as u128) as u64, Ordering::Relaxed);
  }

  fn snapshot(&self) -> Value {
    let count = self.count.load(Ordering::Relaxed);
    let micros = self.micros.load(Ordering::Relaxed);
    json!({
      "count": count,
      "totalMicros": micros,
      "avgMicros": micros.checked_div(count).unwrap_or(0),
    })
  }
}

#[derive(Default)]
pub(super) struct StageTimings {
  pub(super) claim: StageTiming,
  pub(super) inventory: StageTiming,
  pub(super) prefetch: StageTiming,
  pub(super) project: StageTiming,
  pub(super) provider_bulk: StageTiming,
  pub(super) commit: StageTiming,
  pub(super) complete: StageTiming,
}

impl StageTimings {
  fn snapshot(&self) -> Value {
    json!({
      "claim": self.claim.snapshot(),
      "inventory": self.inventory.snapshot(),
      "prefetch": self.prefetch.snapshot(),
      "project": self.project.snapshot(),
      "providerBulk": self.provider_bulk.snapshot(),
      "commit": self.commit.snapshot(),
      "complete": self.complete.snapshot(),
    })
  }
}

#[derive(Default)]
pub(super) struct FailureCounters {
  source_too_large: AtomicU64,
  invalid_yjs_binary: AtomicU64,
  cyclic_block_parent: AtomicU64,
  projection_parser_error: AtomicU64,
  invalid_acl_role: AtomicU64,
  provider_payload_too_large: AtomicU64,
  provider_rejected: AtomicU64,
  other_source_invalid: AtomicU64,
}

impl FailureCounters {
  fn increment(&self, failure_code: &str) {
    match failure_code {
      "source_too_large" => self.source_too_large.fetch_add(1, Ordering::Relaxed),
      "invalid_yjs_binary" => self.invalid_yjs_binary.fetch_add(1, Ordering::Relaxed),
      "cyclic_block_parent" => self.cyclic_block_parent.fetch_add(1, Ordering::Relaxed),
      "projection_parser_error" => self.projection_parser_error.fetch_add(1, Ordering::Relaxed),
      "invalid_acl_role" => self.invalid_acl_role.fetch_add(1, Ordering::Relaxed),
      "provider_payload_too_large" => self.provider_payload_too_large.fetch_add(1, Ordering::Relaxed),
      code if code.starts_with("provider_rejected") => self.provider_rejected.fetch_add(1, Ordering::Relaxed),
      _ => self.other_source_invalid.fetch_add(1, Ordering::Relaxed),
    };
  }

  fn snapshot(&self) -> Value {
    json!({
      "source_too_large": self.source_too_large.load(Ordering::Relaxed),
      "invalid_yjs_binary": self.invalid_yjs_binary.load(Ordering::Relaxed),
      "cyclic_block_parent": self.cyclic_block_parent.load(Ordering::Relaxed),
      "projection_parser_error": self.projection_parser_error.load(Ordering::Relaxed),
      "invalid_acl_role": self.invalid_acl_role.load(Ordering::Relaxed),
      "provider_payload_too_large": self.provider_payload_too_large.load(Ordering::Relaxed),
      "provider_rejected": self.provider_rejected.load(Ordering::Relaxed),
      "other_source_invalid": self.other_source_invalid.load(Ordering::Relaxed),
    })
  }
}

struct WindowSample {
  at: Instant,
  workspaces: u64,
  documents: u64,
}

#[derive(Default)]
pub(super) struct SearchObservability {
  pub(super) provider_requests: AtomicU64,
  pub(super) provider_latency_micros: AtomicU64,
  pub(super) missing_published: AtomicU64,
  pub(super) projection_mismatch: AtomicU64,
  pub(super) canonical_permission: AtomicU64,
  pub(super) generation_gc_failures: AtomicU64,
  pub(super) workspaces_completed: AtomicU64,
  pub(super) documents_published: AtomicU64,
  pub(super) documents_missing_source_converged: AtomicU64,
  pub(super) documents_empty_projected: AtomicU64,
  pub(super) documents_non_ordinary_skipped: AtomicU64,
  pub(super) bulk_requests: AtomicU64,
  pub(super) bulk_items: AtomicU64,
  pub(super) bulk_413_splits: AtomicU64,
  pub(super) stages: StageTimings,
  failures: FailureCounters,
  window: Mutex<VecDeque<WindowSample>>,
}

impl SearchObservability {
  pub(super) fn record_document_failure(
    &self,
    generation_id: Uuid,
    workspace_id: &str,
    doc_id: &str,
    failure_code: &str,
    reason: &str,
  ) {
    self.failures.increment(failure_code);
    let compact_reason = reason.replace(['\n', '\r'], " ");
    let compact_reason = truncate_utf8_bytes(&compact_reason, MAX_LOG_REASON_BYTES);
    eprintln!(
      "[search_projection] level=warn event=document_projection_failed generation_id={generation_id} \
       workspace_id={workspace_id} doc_id={doc_id} failure_code={failure_code} reason={compact_reason}"
    );
  }

  pub(super) fn record_progress(&self, workspaces_delta: u64, documents_delta: u64) {
    if workspaces_delta == 0 && documents_delta == 0 {
      return;
    }
    let total_ws = self.workspaces_completed.fetch_add(workspaces_delta, Ordering::Relaxed) + workspaces_delta;
    let total_docs = self.documents_published.fetch_add(documents_delta, Ordering::Relaxed) + documents_delta;
    if let Ok(mut window) = self.window.lock() {
      let now = Instant::now();
      while let Some(front) = window.front() {
        if now.duration_since(front.at) > SLIDING_WINDOW {
          window.pop_front();
        } else {
          break;
        }
      }
      if window.len() >= MAX_WINDOW_SAMPLES {
        window.pop_front();
      }
      window.push_back(WindowSample {
        at: now,
        workspaces: total_ws,
        documents: total_docs,
      });
    }
  }

  pub(super) fn throughput_and_eta(&self, pending_workspaces: i64) -> (f64, f64, Option<f64>) {
    let Ok(mut window) = self.window.lock() else {
      return (0.0, 0.0, None);
    };
    let now = Instant::now();
    while let Some(front) = window.front() {
      if now.duration_since(front.at) > SLIDING_WINDOW {
        window.pop_front();
      } else {
        break;
      }
    }
    let (Some(first), Some(last)) = (window.front(), window.back()) else {
      return (0.0, 0.0, None);
    };
    let elapsed_secs = last.at.duration_since(first.at).as_secs_f64();
    if elapsed_secs < 0.001 {
      return (0.0, 0.0, None);
    }
    let ws_delta = last.workspaces.saturating_sub(first.workspaces) as f64;
    let doc_delta = last.documents.saturating_sub(first.documents) as f64;
    let ws_per_sec = ws_delta / elapsed_secs;
    let ws_per_hour = ws_per_sec * 3600.0;
    let docs_per_sec = doc_delta / elapsed_secs;
    let eta_secs = if pending_workspaces <= 0 {
      Some(0.0)
    } else if ws_per_sec > 0.0 {
      Some(pending_workspaces as f64 / ws_per_sec)
    } else {
      None
    };
    (ws_per_hour, docs_per_sec, eta_secs)
  }

  pub(super) fn failure_breakdown(&self) -> Value {
    self.failures.snapshot()
  }

  pub(super) fn stage_timings(&self) -> Value {
    self.stages.snapshot()
  }
}

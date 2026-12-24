use std::{
  sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
  time::Instant,
};

use crate::runtime::types::{RuntimeEmbeddingStageMetrics, RuntimeEmbeddingStages, RuntimeEmbeddingWorkerMetrics};

#[derive(Clone, Copy)]
pub(super) enum Stage {
  Probe,
  Claim,
  Materialize,
  Provider,
  Commit,
  Gc,
}

#[derive(Default)]
struct StageCounter {
  count: AtomicU64,
  micros: AtomicU64,
}

#[derive(Default)]
pub(in crate::runtime::backend_runtime) struct Telemetry {
  enabled: AtomicBool,
  stages: [StageCounter; 6],
  pub(in crate::runtime::backend_runtime) paused: AtomicBool,
  pub(super) active_slots: AtomicU64,
  pub(super) documents: AtomicU64,
  pub(super) chunks: AtomicU64,
  pub(super) projection_failures: AtomicU64,
  pub(super) index_failures: AtomicU64,
  pub(super) terminal_failures: AtomicU64,
  pub(super) errors: AtomicU64,
  pub(super) timeouts: AtomicU64,
  pub(super) backpressure: AtomicU64,
}

impl Telemetry {
  pub(in crate::runtime::backend_runtime) fn new(enabled: bool) -> Self {
    Self {
      enabled: AtomicBool::new(enabled),
      ..Self::default()
    }
  }

  pub(in crate::runtime::backend_runtime) fn set_enabled(&self, enabled: bool) {
    self.enabled.store(enabled, Relaxed);
  }

  pub(super) fn add(&self, counter: &AtomicU64, amount: u64) {
    if self.enabled.load(Relaxed) {
      counter.fetch_add(amount, Relaxed);
    }
  }

  pub(super) fn active(&self) -> Option<ActiveSlot<'_>> {
    self.enabled.load(Relaxed).then(|| {
      self.active_slots.fetch_add(1, Relaxed);
      ActiveSlot(self)
    })
  }

  pub(super) fn measure(&self, stage: Stage) -> Option<Measurement<'_>> {
    self.enabled.load(Relaxed).then(|| Measurement {
      counter: &self.stages[stage as usize],
      start: Instant::now(),
    })
  }

  pub(in crate::runtime::backend_runtime) fn snapshot(&self) -> RuntimeEmbeddingWorkerMetrics {
    let load = |stage: Stage| {
      let counter = &self.stages[stage as usize];
      RuntimeEmbeddingStageMetrics {
        count: counter.count.load(Relaxed) as f64,
        micros: counter.micros.load(Relaxed) as f64,
      }
    };
    RuntimeEmbeddingWorkerMetrics {
      stages: RuntimeEmbeddingStages {
        probe: load(Stage::Probe),
        claim: load(Stage::Claim),
        materialize: load(Stage::Materialize),
        provider: load(Stage::Provider),
        commit: load(Stage::Commit),
        gc: load(Stage::Gc),
      },
      enabled: self.enabled.load(Relaxed),
      paused: self.paused.load(Relaxed),
      active_slots: self.active_slots.load(Relaxed) as f64,
      documents: self.documents.load(Relaxed) as f64,
      chunks: self.chunks.load(Relaxed) as f64,
      projection_failures: self.projection_failures.load(Relaxed) as f64,
      index_failures: self.index_failures.load(Relaxed) as f64,
      terminal_failures: self.terminal_failures.load(Relaxed) as f64,
      errors: self.errors.load(Relaxed) as f64,
      timeouts: self.timeouts.load(Relaxed) as f64,
      backpressure: self.backpressure.load(Relaxed) as f64,
    }
  }
}

pub(super) struct ActiveSlot<'a>(&'a Telemetry);

impl Drop for ActiveSlot<'_> {
  fn drop(&mut self) {
    self.0.active_slots.fetch_sub(1, Relaxed);
  }
}

pub(super) struct Measurement<'a> {
  counter: &'a StageCounter,
  start: Instant,
}

impl Drop for Measurement<'_> {
  fn drop(&mut self) {
    let elapsed = self.start.elapsed().as_micros() as u64;
    self.counter.micros.fetch_add(elapsed, Relaxed);
    self.counter.count.fetch_add(1, Relaxed);
  }
}

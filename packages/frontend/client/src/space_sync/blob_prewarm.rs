//! Bounded local batch prewarm for cached workspace blobs on document mount.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use affine_store::{AccountScope, blob::matches_blob_sha256};

use crate::session::WorkspaceSession;

/// Default total byte cap for synchronous local first-frame prewarm (8 MiB).
pub const DEFAULT_PREWARM_MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// Default single-blob byte cap for synchronous local first-frame prewarm (2 MiB).
pub const DEFAULT_PREWARM_MAX_SINGLE_BLOB_BYTES: usize = 2 * 1024 * 1024;
/// Default key count cap for one synchronous local first-frame prewarm batch.
pub const DEFAULT_PREWARM_MAX_ITEMS: usize = 32;
/// Default read time budget (ms) for synchronous local first-frame prewarm.
pub const DEFAULT_PREWARM_MAX_ELAPSED_MS: u64 = 16;

/// Budget guardrails for bounded local blob prewarm during document mount.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobPrewarmBudget {
    pub max_total_bytes: usize,
    pub max_single_blob_bytes: usize,
    pub max_items: usize,
    pub max_elapsed_ms: u64,
}

impl Default for BlobPrewarmBudget {
    fn default() -> Self {
        Self {
            max_total_bytes: DEFAULT_PREWARM_MAX_TOTAL_BYTES,
            max_single_blob_bytes: DEFAULT_PREWARM_MAX_SINGLE_BLOB_BYTES,
            max_items: DEFAULT_PREWARM_MAX_ITEMS,
            max_elapsed_ms: DEFAULT_PREWARM_MAX_ELAPSED_MS,
        }
    }
}

/// Outcome of a bounded local batch read from disk.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LocalBlobBatchOutcome {
    pub blobs: BTreeMap<String, Vec<u8>>,
    pub timed_out: bool,
}

/// Synchronous bounded batch reader for local blob storage (SQLite `get_blobs_batch_bounded`).
pub trait LocalBlobBatchReader: Send + Sync {
    fn read_blobs_batch(
        &self,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> LocalBlobBatchOutcome;
}

/// Result of prewarming local cached blobs for a mounted document.
#[derive(Clone, Debug, Default)]
pub struct BlobPrewarmResult {
    pub loaded: HashMap<String, Arc<Vec<u8>>>,
    pub deferred: Vec<String>,
    pub timed_out: bool,
}

/// Lock-free prewarm plan captured under a brief session lock and executed off-lock.
pub struct LocalBlobPrewarmPlan {
    pub scope: Option<AccountScope>,
    pub workspace_id: String,
    pub already_loaded: HashMap<String, Arc<Vec<u8>>>,
    pub missing_keys: Vec<String>,
    pub deferred: Vec<String>,
    reader: Option<Arc<dyn LocalBlobBatchReader>>,
}

impl LocalBlobPrewarmPlan {
    /// Whether disk I/O is needed outside the session lock.
    pub fn needs_disk_read(&self) -> bool {
        !self.missing_keys.is_empty() && self.reader.is_some()
    }

    /// Execute the bounded disk batch read outside any session lock.
    pub fn execute(&self, budget: &BlobPrewarmBudget) -> LocalBlobBatchOutcome {
        if self.missing_keys.is_empty() {
            return LocalBlobBatchOutcome::default();
        }
        let Some(reader) = &self.reader else {
            return LocalBlobBatchOutcome::default();
        };
        reader.read_blobs_batch(&self.missing_keys, budget)
    }
}

/// Read a bounded batch of blobs from SQLite within `budget` (filtering oversized blobs in SQL).
#[cfg(not(target_family = "wasm"))]
pub async fn read_sqlite_blobs_batch_bounded(
    store: &crate::SqliteWorkspaceStore,
    keys: &[String],
    budget: &BlobPrewarmBudget,
) -> LocalBlobBatchOutcome {
    let timeout = std::time::Duration::from_millis(budget.max_elapsed_ms.max(1));
    match tokio::time::timeout(
        timeout,
        store.storage().get_blobs_batch_bounded(
            keys,
            budget.max_single_blob_bytes,
            budget.max_total_bytes,
        ),
    )
    .await
    {
        Ok(Ok(records)) => LocalBlobBatchOutcome {
            blobs: records.into_iter().map(|(k, r)| (k, r.data)).collect(),
            timed_out: false,
        },
        Ok(Err(_)) => LocalBlobBatchOutcome::default(),
        Err(_) => LocalBlobBatchOutcome {
            blobs: BTreeMap::new(),
            timed_out: true,
        },
    }
}

impl WorkspaceSession {
    /// Attach a synchronous bounded batch reader for local blob storage (SQLite).
    pub fn set_local_blob_batch_reader(&mut self, reader: Arc<dyn LocalBlobBatchReader>) {
        self.fetched_blobs.batch_reader = Some(reader);
    }

    /// Clone the attached local batch reader, if any.
    pub fn local_blob_batch_reader(&self) -> Option<Arc<dyn LocalBlobBatchReader>> {
        self.fetched_blobs.batch_reader.clone()
    }

    /// Capture a lock-free prewarm plan under a brief session lock.
    ///
    /// Callers drop the session lock, run [`LocalBlobPrewarmPlan::execute`], then re-lock and call
    /// [`WorkspaceSession::commit_local_blob_prewarm`] so UI threads never hold the session mutex
    /// across disk I/O.
    pub fn prepare_local_blob_prewarm(
        &mut self,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> LocalBlobPrewarmPlan {
        let mut seen = BTreeSet::new();
        let mut already_loaded = HashMap::new();
        let mut missing_keys = Vec::new();
        let mut deferred = Vec::new();
        for key in keys {
            if key.is_empty() || !seen.insert(key.as_str()) {
                continue;
            }
            if let Some(bytes) = self.blob_shared_bytes(key) {
                already_loaded.insert(key.clone(), bytes);
            } else if let Some(bytes) = self.fetched_blobs.bytes.get(key).cloned() {
                self.fetched_blobs.touch(key);
                already_loaded.insert(key.clone(), bytes);
            } else if let Some(bytes) = self.promote_staged_prefetch_to_fetched(key) {
                already_loaded.insert(key.clone(), bytes);
            } else if missing_keys.len() < budget.max_items {
                missing_keys.push(key.clone());
            } else {
                deferred.push(key.clone());
            }
        }
        let reader = if missing_keys.is_empty() {
            None
        } else {
            self.fetched_blobs.batch_reader.clone()
        };
        if reader.is_none() && !missing_keys.is_empty() {
            deferred.extend(std::mem::take(&mut missing_keys));
        }
        LocalBlobPrewarmPlan {
            scope: self.sync_scope.clone(),
            workspace_id: self.space_id.clone(),
            already_loaded,
            missing_keys,
            deferred,
            reader,
        }
    }

    /// Commit an off-lock prewarm outcome after verifying `(sync_scope, space_id)` still matches.
    pub fn commit_local_blob_prewarm(
        &mut self,
        plan: LocalBlobPrewarmPlan,
        outcome: LocalBlobBatchOutcome,
        budget: &BlobPrewarmBudget,
    ) -> BlobPrewarmResult {
        let mut result = BlobPrewarmResult {
            loaded: plan.already_loaded,
            deferred: plan.deferred,
            timed_out: outcome.timed_out,
        };
        if self.space_id != plan.workspace_id || self.sync_scope != plan.scope {
            result.loaded.clear();
            result.deferred.extend(plan.missing_keys);
            return result;
        }
        let mut used_bytes = 0usize;
        for key in plan.missing_keys {
            let Some(bytes) = outcome.blobs.get(&key) else {
                result.deferred.push(key);
                continue;
            };
            if bytes.is_empty()
                || !matches_blob_sha256(&key, bytes)
                || bytes.len() > budget.max_single_blob_bytes
                || used_bytes.saturating_add(bytes.len()) > budget.max_total_bytes
            {
                result.deferred.push(key);
                continue;
            }
            used_bytes = used_bytes.saturating_add(bytes.len());
            if self.store_fetched_blob(&key, bytes.clone(), false)
                && let Some(shared) = self.fetched_blobs.bytes.get(&key).cloned()
            {
                result.loaded.insert(key, shared);
            } else {
                result.deferred.push(key);
            }
        }
        result
    }

    /// Prewarm local cached blobs for `keys` in the active workspace using its current sync scope.
    pub fn prewarm_local_blobs_for_workspace(
        &mut self,
        expected_workspace: &str,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> BlobPrewarmResult {
        let scope = self.sync_scope.clone();
        self.prewarm_local_blobs_for_keys(scope.as_ref(), expected_workspace, keys, budget)
    }

    /// Prewarm local cached blobs for `keys` in one bounded batch read.
    ///
    /// Deduplicates by `(expected_scope, expected_workspace, key)`, verifies SHA-256, respects
    /// byte and time guardrails, and leaves oversized or timed-out keys in `deferred`.
    pub fn prewarm_local_blobs_for_keys(
        &mut self,
        expected_scope: Option<&AccountScope>,
        expected_workspace: &str,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> BlobPrewarmResult {
        if self.space_id != expected_workspace || self.sync_scope.as_ref() != expected_scope {
            return BlobPrewarmResult::default();
        }
        let plan = self.prepare_local_blob_prewarm(keys, budget);
        let outcome = plan.execute(budget);
        self.commit_local_blob_prewarm(plan, outcome, budget)
    }
}

/// Generation-scoped two-phase tracker for async blob persistence queues (such as IndexedDB).
///
/// Each accepted write batch is assigned the target `committed_writes` counter of the store queue.
/// Batches remain protected from LRU eviction until the store advances past their target commit
/// sequence, and are rolled back immediately on synchronous submission failure or non-retryable
/// async failure so no blob or upload receipt is lost.
#[derive(Debug, Default)]
pub struct BlobPersistTracker {
    generation: u64,
    next_commit_seq: u64,
    in_flight: std::collections::VecDeque<(u64, super::PendingBlobWriteBatch)>,
}

impl BlobPersistTracker {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            next_commit_seq: 0,
            in_flight: std::collections::VecDeque::new(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Record a write batch that the host store accepted into its FIFO write queue.
    pub fn record_queued(
        &mut self,
        generation: u64,
        commit_seq: u64,
        batch: super::PendingBlobWriteBatch,
    ) {
        if generation != self.generation || batch.is_empty() {
            return;
        }
        self.next_commit_seq = self.next_commit_seq.max(commit_seq);
        self.in_flight.push_back((commit_seq, batch));
    }

    /// Advance the store write sequence when any non-empty batch is accepted by the store.
    pub fn note_store_write_queued(&mut self) -> u64 {
        self.next_commit_seq = self.next_commit_seq.saturating_add(1);
        self.next_commit_seq
    }

    /// Reconcile in-flight batches against the store's committed write counter and failure state.
    ///
    /// Ignores stale generation acknowledgements. Batches with `seq <= committed_writes` are
    /// confirmed and release their LRU pin. Remaining batches are rolled back only when the store
    /// failed and dropped its pending queue, while retryable pending queues stay protected without
    /// double-queuing.
    pub fn reconcile(
        &mut self,
        session: &mut WorkspaceSession,
        generation: u64,
        committed_writes: u64,
        has_pending_storage: bool,
        storage_failed: bool,
    ) {
        if generation != self.generation {
            return;
        }
        while let Some((target_seq, _)) = self.in_flight.front() {
            if *target_seq <= committed_writes {
                if let Some((_, batch)) = self.in_flight.pop_front() {
                    session.confirm_blob_writes(&batch);
                }
            } else {
                break;
            }
        }
        if !has_pending_storage {
            if storage_failed {
                while let Some((_, batch)) = self.in_flight.pop_front() {
                    session.rollback_blob_writes(&batch);
                }
            } else {
                while let Some((_, batch)) = self.in_flight.pop_front() {
                    session.confirm_blob_writes(&batch);
                }
            }
        }
    }

    /// Reset to a new generation (for example on replica reopen), rolling back unconfirmed batches.
    pub fn reset_generation(&mut self, session: &mut WorkspaceSession, next_generation: u64) {
        while let Some((_, batch)) = self.in_flight.pop_front() {
            session.rollback_blob_writes(&batch);
        }
        self.generation = next_generation;
        self.next_commit_seq = 0;
    }
}

#[cfg(test)]
mod persist_tracker_tests {
    use super::*;
    use crate::HostKind;
    use affine_store::blob::compute_blob_key;

    fn test_session() -> WorkspaceSession {
        WorkspaceSession::new(
            "ws-web-persist",
            "alice",
            1,
            HostKind::Web,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap()
    }

    #[test]
    fn sync_persist_throw_rolls_back_immediately_and_keeps_blob_unpersisted() {
        let mut session = test_session();
        let bytes = vec![11u8; 64];
        let key = compute_blob_key(&bytes);
        assert!(session.store_fetched_blob(&key, bytes, true));

        let batch = session.begin_blob_writes();
        assert_eq!(batch.fetched_blobs.len(), 1);
        assert!(session.has_pending_blob_writes());

        // Simulated synchronous `io.persist(...)` throw rolls back immediately.
        session.rollback_blob_writes(&batch);
        assert!(session.has_pending_blob_writes());
        let retry = session.begin_blob_writes();
        assert_eq!(retry.fetched_blobs.len(), 1);
        assert_eq!(retry.fetched_blobs[0].0, key);
    }

    #[test]
    fn two_batches_one_commits_one_fails_confirms_first_and_preserves_second() {
        let mut session = test_session();
        session.set_fetched_blob_budget(64);
        let mut tracker = BlobPersistTracker::new(1);

        let bytes_a = vec![1u8; 64];
        let key_a = compute_blob_key(&bytes_a);
        assert!(session.store_fetched_blob(&key_a, bytes_a, true));
        let seq_a = tracker.note_store_write_queued();
        let batch_a = session.begin_blob_writes();
        tracker.record_queued(1, seq_a, batch_a);

        let bytes_b = vec![2u8; 64];
        let key_b = compute_blob_key(&bytes_b);
        assert!(session.store_fetched_blob(&key_b, bytes_b, true));
        let seq_b = tracker.note_store_write_queued();
        let batch_b = session.begin_blob_writes();
        tracker.record_queued(1, seq_b, batch_b);

        // Both stay protected while in flight (128 B > 64 B budget).
        assert_eq!(session.fetched_blob_bytes(), 128);

        // Stale generation ack is ignored.
        tracker.reconcile(&mut session, 0, 2, false, false);
        assert_eq!(tracker.in_flight_count(), 2);
        assert_eq!(session.fetched_blob_bytes(), 128);

        // Batch 1 commits (`committed_writes = 1`), batch 2 fails asynchronously while JS keeps it
        // in `writes` for retry (`has_pending_storage = true, storage_failed = true`).
        tracker.reconcile(&mut session, 1, 1, true, true);
        assert_eq!(tracker.in_flight_count(), 1);
        // Batch 1 is now clean and evicted by the 64 B LRU; batch 2 stays pinned without double-queue.
        assert!(session.displayable_blob(&key_a).is_none());
        assert!(session.displayable_blob(&key_b).is_some());
        assert!(session.begin_blob_writes().is_empty());

        // If JS drops the failed queue (`has_pending_storage = false, storage_failed = true`),
        // batch 2 rolls back and becomes re-queueable.
        tracker.reconcile(&mut session, 1, 1, false, true);
        assert_eq!(tracker.in_flight_count(), 0);
        let requeued = session.begin_blob_writes();
        assert_eq!(requeued.fetched_blobs.len(), 1);
        assert_eq!(requeued.fetched_blobs[0].0, key_b);

        // After commit confirmation, `has_pending_blob_writes()` clears and 64 B LRU holds cleanly.
        let seq_retry = tracker.note_store_write_queued();
        tracker.record_queued(1, seq_retry, requeued);
        tracker.reconcile(&mut session, 1, seq_retry, false, false);
        assert!(!session.has_pending_blob_writes());
        assert!(session.fetched_blob_bytes() <= 64);
    }
}

//! What holds the loads of one document: a revoked permission, a rate limit, and a repair that is
//! used up.

use affine_store::PeerFailureReason;

use super::{DocSyncCoordinator, LoadRepair};
use crate::WorkspaceSession;

/// Wait after a rate limit that names no wait.
pub(super) const RATE_LIMIT_WAIT_MS: u64 = 1_000;

impl DocSyncCoordinator {
    /// Record the rate limit that ended the load of `doc_id` that is out, for an editor or for the
    /// catalog. The limit belongs to the document, so it holds the next load of both.
    pub(super) fn on_load_failed(&mut self, doc_id: &str, reason: &PeerFailureReason, now_ms: i64) {
        if let PeerFailureReason::RateLimited { retry_after_ms } = reason
            && (self.is_load_in_flight(doc_id) || self.catalog.loads.contains_key(doc_id))
        {
            self.limit_load(doc_id, *retry_after_ms, now_ms);
        }
    }

    pub(super) fn limit_load(&mut self, doc_id: &str, retry_after_ms: Option<u64>, now_ms: i64) {
        let wait = i64::try_from(retry_after_ms.unwrap_or(RATE_LIMIT_WAIT_MS)).unwrap_or(i64::MAX);
        self.limited_loads
            .insert(doc_id.to_owned(), now_ms.saturating_add(wait));
    }

    /// The network lost the load of `doc_id` that is out. A repair goes out again.
    pub(super) fn renew_lost_repair(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && entry.load_repair == LoadRepair::Spent
        {
            entry.load_repair = LoadRepair::Due;
        }
    }

    /// Whether no load of `doc_id` can go out: its permission is revoked, or a rate limit holds it.
    pub(super) fn is_load_blocked(&self, doc_id: &str, now_ms: i64) -> bool {
        self.catalog.permission_blocked.contains(doc_id)
            || (self.limited_loads.get(doc_id)).is_some_and(|until| now_ms < *until)
    }

    /// A retry during the wait of a rate limit ends the failure. The load goes out after the wait.
    pub(super) fn retry_after_limit(&mut self, doc_id: &str) {
        if self.limited_loads.contains_key(doc_id)
            && let Some(entry) = self.entries.get_mut(doc_id)
        {
            entry.load_failed = false;
        }
    }

    /// Take the documents whose rate limit ended.
    pub(super) fn take_unlimited_loads(&mut self, now_ms: i64) -> Vec<String> {
        let ended = (self.limited_loads.iter())
            .filter(|(_, until)| now_ms >= **until)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in &ended {
            self.limited_loads.remove(id);
        }
        ended
    }

    /// A new connection asks for the permissions and the limits again. The catalog keeps its
    /// revoked documents until the next inventory lists them.
    pub(super) fn end_load_blocks(&mut self) {
        self.limited_loads.clear();
        if !self.catalog.enabled {
            self.catalog.permission_blocked.clear();
        }
    }
}

impl WorkspaceSession {
    /// Load the documents of the editors whose rate limit ended. The catalog queue holds the other
    /// ones. A workspace root whose load failed waits for a retry, as after each other failure.
    pub(super) fn poll_limited_loads(&mut self, now_ms: i64) {
        for id in self.doc_sync.take_unlimited_loads(now_ms) {
            let is_failed_root = id == self.space_id && self.doc_sync.progress_load_failed(&id);
            if !is_failed_root
                && (self.has_local_state(&id) || self.catalog_foreground_held(&id))
                && !self.doc_sync.is_permanently_deleted(&id)
                && !self.doc_sync.is_load_in_flight(&id)
            {
                self.dispatch_incremental_load(&id, now_ms);
            }
        }
    }
}

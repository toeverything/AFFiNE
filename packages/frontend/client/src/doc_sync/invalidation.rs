//! Coalesced `space:broadcast-doc-invalidation` repair and the `space:load-doc-timestamps`
//! answer that closes it.

use std::collections::BTreeMap;

use super::{DocSyncCoordinator, DocSyncPhase, INVALIDATION_COALESCE_WINDOW_MS};

impl DocSyncCoordinator {
    /// Remember that broadcasts of a loaded page can be missing from now on. A page without a load
    /// on this connection asks for its state anyway.
    #[cfg(feature = "cloud-sync")]
    pub(super) fn on_unsubscribed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && (entry.load_in_flight || entry.phase == DocSyncPhase::Synced)
        {
            entry.subscription_gap = true;
        }
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn has_subscription_gap(&self, doc_id: &str) -> bool {
        self.entry(doc_id).is_some_and(|e| e.subscription_gap)
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn is_repair_pending(&self) -> bool {
        self.invalidation.in_flight || self.invalidation.scheduled_at_ms.is_some()
    }

    /// Record a `space:broadcast-doc-invalidation` signal and schedule a coalesced 50 ms repair
    /// window if no repair is currently scheduled or in flight.
    pub fn on_doc_invalidated(&mut self, now_ms: i64) {
        self.invalidation.pending = true;
        self.schedule_invalidation_repair(now_ms);
    }

    fn schedule_invalidation_repair(&mut self, now_ms: i64) {
        if self.invalidation.scheduled_at_ms.is_some() || self.invalidation.in_flight {
            return;
        }
        self.invalidation.scheduled_at_ms =
            Some(now_ms.saturating_add(INVALIDATION_COALESCE_WINDOW_MS));
    }

    /// Check if the 50 ms invalidation window has elapsed and no repair is in flight.
    pub fn take_due_invalidation_repair(&mut self, now_ms: i64) -> bool {
        if self.invalidation.in_flight {
            return false;
        }
        if self
            .invalidation
            .scheduled_at_ms
            .is_some_and(|at| now_ms >= at)
        {
            self.invalidation.scheduled_at_ms = None;
            self.invalidation.pending = false;
            return true;
        }
        false
    }

    pub fn on_invalidation_repair_started(&mut self) {
        self.invalidation.in_flight = true;
        self.invalidation.pending = false;
        self.invalidation.scheduled_at_ms = None;
    }

    /// Process the peer inventory, returning document IDs whose server
    /// timestamp strictly exceeds the last known `remote_ts`, without creating entries for
    /// unmanaged documents.
    pub fn on_doc_timestamps_loaded(
        &mut self,
        timestamps: &BTreeMap<String, i64>,
        now_ms: i64,
        mut is_managed: impl FnMut(&str) -> bool,
    ) -> Vec<String> {
        self.invalidation.in_flight = false;
        let mut advanced = Vec::new();
        for (doc_id, &server_ts) in timestamps {
            let entry = if let Some(existing) = self.entries.get_mut(doc_id.as_str()) {
                existing
            } else if is_managed(doc_id) {
                self.entries.entry(doc_id.clone()).or_default()
            } else {
                continue;
            };
            if entry.remote_ts.is_some_and(|prev| prev >= server_ts) {
                continue;
            }
            entry.remote_ts = Some(server_ts);
            entry.load_repair = super::LoadRepair::Available;
            advanced.push(doc_id.clone());
        }
        if self.invalidation.pending {
            self.schedule_invalidation_repair(now_ms);
        }
        advanced
    }

    pub fn on_load_timestamps_failed(&mut self, now_ms: i64) {
        self.invalidation.in_flight = false;
        if self.invalidation.pending {
            self.schedule_invalidation_repair(now_ms);
        }
    }

    /// Reset sync tracking so known docs re-pull remote baselines while keeping pending pushes,
    /// pending remote deletions, and any active in-flight `LoadingRemote` state intact.
    pub fn reset_sync(&mut self) {
        self.invalidation.pending = true;
        for (id, entry) in &mut self.entries {
            if matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. }) {
                continue;
            }
            entry.remote_baseline_known = false;
            entry.remote_ts = None;
            if entry.load_in_flight {
                entry.stale_reload_needed = true;
            } else if matches!(
                entry.phase,
                DocSyncPhase::Synced
                    | DocSyncPhase::MissingOnServer
                    | DocSyncPhase::LoadingRemote { .. }
            ) {
                self.loading_candidates.remove(id);
                entry.phase = DocSyncPhase::Idle;
            }
            if entry.needs_push || !entry.in_flight_pushes.is_empty() {
                entry.needs_reconcile_push = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_sync_clears_synced_baselines_while_preserving_pending_pushes_and_deletes() {
        let mut coordinator = DocSyncCoordinator::new();
        coordinator.on_doc_loaded("synced-doc", 100);
        coordinator.on_doc_not_found("missing-doc", false);
        let _ = coordinator.mark_local_write("dirty-doc");
        coordinator.mark_permanently_deleted("deleted-doc");

        coordinator.reset_sync();

        assert!(coordinator.invalidation.pending);
        let synced = coordinator.entry("synced-doc").expect("synced entry");
        assert_eq!(synced.phase, DocSyncPhase::Idle);
        assert!(!synced.remote_baseline_known);
        let missing = coordinator.entry("missing-doc").expect("missing entry");
        assert_eq!(missing.phase, DocSyncPhase::Idle);
        let dirty = coordinator.entry("dirty-doc").expect("dirty entry");
        assert!(dirty.needs_push);
        assert!(dirty.needs_reconcile_push);
        assert!(matches!(
            coordinator.entry("deleted-doc").map(|e| &e.phase),
            Some(DocSyncPhase::PendingRemoteDelete { .. })
        ));
    }

    #[test]
    fn reset_sync_preserves_in_flight_loading_remote_staged_deltas_and_converges() {
        let mut coordinator = DocSyncCoordinator::new();
        assert_eq!(coordinator.begin_remote_load("doc-remote"), Ok(true));
        coordinator.mark_load_in_flight("doc-remote");
        assert!(coordinator.stage_remote_delta_if_loading("doc-remote", &[1, 2, 3]));

        coordinator.reset_sync();

        assert!(coordinator.is_loading("doc-remote"));
        assert!(coordinator.is_load_in_flight("doc-remote"));
        assert!(
            coordinator
                .entry("doc-remote")
                .is_some_and(|e| e.stale_reload_needed)
        );
        let staged = coordinator.on_doc_loaded("doc-remote", 500);
        assert_eq!(staged, vec![vec![1, 2, 3]]);
        assert!(coordinator.take_stale_reload_needed("doc-remote"));
        assert!(!coordinator.is_load_in_flight("doc-remote"));
        coordinator.mark_load_in_flight("doc-remote");
        assert!(coordinator.on_doc_loaded("doc-remote", 600).is_empty());
        assert!(coordinator.is_synced("doc-remote"));
        assert!(
            !coordinator
                .entry("doc-remote")
                .is_some_and(|e| e.stale_reload_needed)
        );
    }
}

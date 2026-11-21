//! Coalesced `space:broadcast-doc-invalidation` repair and the `space:load-doc-timestamps`
//! answer that closes it.

use std::collections::BTreeMap;

use super::{DocSyncCoordinator, INVALIDATION_COALESCE_WINDOW_MS};

impl DocSyncCoordinator {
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
    }

    /// Process `SpaceSyncEvent::DocTimestampsLoaded`, returning document IDs whose server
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
}

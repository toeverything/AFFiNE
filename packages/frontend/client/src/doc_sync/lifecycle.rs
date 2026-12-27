//! Remote load lifecycle, repair tracking, push acknowledgements, and eviction for
//! `DocSyncCoordinator`.

#[cfg(feature = "cloud-sync")]
use super::LoadRepair;
use super::{
    DocSyncCoordinator, DocSyncPhase, MAX_LOADING_STAGED_BYTES, MAX_LOADING_STAGED_DELTAS,
};

impl DocSyncCoordinator {
    /// Return true when a document without a local baseline is ready to load.
    pub fn begin_remote_load(&mut self, doc_id: &str) -> Result<bool, ()> {
        let entry = self.entry_mut(doc_id);
        if entry.phase == DocSyncPhase::MissingOnServer {
            return Err(());
        }
        if !matches!(entry.phase, DocSyncPhase::LoadingRemote { .. }) {
            entry.phase = DocSyncPhase::LoadingRemote {
                staged_deltas: Vec::new(),
            };
            let ready = !entry.load_in_flight;
            self.sync_phase_candidates(doc_id);
            self.sync_pending_push_candidate(doc_id);
            return Ok(ready);
        }
        Ok(!entry.load_in_flight)
    }

    pub fn mark_load_in_flight(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        entry.load_in_flight = true;
        entry.subscription_gap = false;
        self.sync_phase_candidates(doc_id);
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn cancel_catalog_load(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_in_flight = false;
            entry.stale_reload_needed = false;
            if matches!(entry.phase, DocSyncPhase::LoadingRemote { .. }) {
                entry.phase = DocSyncPhase::Idle;
            }
            self.sync_phase_candidates(doc_id);
        }
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn mark_load_failed(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        entry.load_failed = true;
        entry.idle_settled = false;
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn is_load_repair_spent(&self, doc_id: &str) -> bool {
        self.entry(doc_id)
            .is_some_and(|e| matches!(e.load_repair, LoadRepair::Spent | LoadRepair::DiffSpent))
    }

    /// Arrange the full load that may repair a bad answer. Return false when it is already used.
    #[cfg(feature = "cloud-sync")]
    pub(super) fn take_load_repair(&mut self, doc_id: &str) -> bool {
        let entry = self.entry_mut(doc_id);
        let free = entry.load_repair == LoadRepair::Available;
        if free {
            entry.load_repair = LoadRepair::Due;
        }
        free
    }

    /// Spend the permission to send a full load or a diff.
    #[cfg(feature = "cloud-sync")]
    pub(super) fn spend_due_load_repair(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_repair = match entry.load_repair {
                LoadRepair::Due => LoadRepair::Spent,
                LoadRepair::DiffOnly => LoadRepair::DiffSpent,
                repair => repair,
            };
        }
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn allow_barrier_diff_only(&mut self, doc_id: &str, full: bool) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && ((full && entry.load_repair == LoadRepair::Spent)
                || (!full && entry.load_repair == LoadRepair::DiffSpent))
        {
            entry.load_repair = LoadRepair::DiffOnly;
        }
    }

    /// Allow another repair: an answer applied, a view asks again, or the server has a new state.
    #[cfg(feature = "cloud-sync")]
    pub(super) fn allow_load_repair(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_repair = LoadRepair::Available;
        }
    }

    pub fn mark_stale_reload_needed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.stale_reload_needed = true;
            self.sync_phase_candidates(doc_id);
        }
    }

    pub fn take_stale_reload_needed(&mut self, doc_id: &str) -> bool {
        let needed = self
            .entries
            .get_mut(doc_id)
            .is_some_and(|e| std::mem::replace(&mut e.stale_reload_needed, false));
        if needed {
            self.sync_phase_candidates(doc_id);
        }
        needed
    }

    pub fn on_load_request_failed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_in_flight = false;
            entry.load_failed = true;
            entry.idle_settled = false;
            entry.stale_reload_needed = false;
            if let DocSyncPhase::LoadingRemote { staged_deltas } = &mut entry.phase {
                staged_deltas.clear();
            }
            self.sync_phase_candidates(doc_id);
        }
    }

    pub fn record_remote_timestamp(&mut self, doc_id: &str, timestamp: i64) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.advance_remote_ts(timestamp);
        }
    }

    /// If `doc_id` is actively loading a remote baseline (`LoadingRemote` with `load_in_flight`),
    /// stage `delta` within bounded limits or mark `stale_reload_needed` once the bound is
    /// reached so a follow-up incremental document load reconciles any missed broadcast.
    pub fn stage_remote_delta_if_loading(&mut self, doc_id: &str, delta: &[u8]) -> bool {
        let Some(entry) = self.entries.get_mut(doc_id) else {
            return false;
        };
        let DocSyncPhase::LoadingRemote { staged_deltas } = &mut entry.phase else {
            return false;
        };
        if !entry.load_in_flight {
            staged_deltas.clear();
            return false;
        }
        let current_bytes: usize = staged_deltas.iter().map(Vec::len).sum();
        if staged_deltas.len() < MAX_LOADING_STAGED_DELTAS
            && current_bytes.saturating_add(delta.len()) <= MAX_LOADING_STAGED_BYTES
        {
            staged_deltas.push(delta.to_vec());
        } else {
            entry.stale_reload_needed = true;
        }
        true
    }

    /// Invalidate the server proof after a failed broadcast apply.
    pub fn on_remote_apply_failed(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        entry.load_failed = true;
        entry.idle_settled = false;
        entry.server_has_state = false;
        if entry.phase == DocSyncPhase::Synced {
            entry.phase = DocSyncPhase::Idle;
        }
        self.server_held_candidates.remove(doc_id);
    }

    /// Transition `doc_id` on a peer load response, returning any staged broadcast deltas
    /// accumulated while `LoadingRemote`.
    pub fn on_doc_loaded(&mut self, doc_id: &str, timestamp: i64) -> Vec<Vec<u8>> {
        let entry = self.entry_mut(doc_id);
        entry.load_in_flight = false;
        entry.remote_baseline_known = true;
        entry.load_failed = false;
        entry.advance_remote_ts(timestamp);
        entry.needs_push |= entry.abandoned_push_seq.is_some();
        let prev_phase = std::mem::replace(&mut entry.phase, DocSyncPhase::Synced);
        let staged = match prev_phase {
            DocSyncPhase::LoadingRemote { staged_deltas } => staged_deltas,
            DocSyncPhase::PendingRemoteDelete { .. } => {
                entry.phase = prev_phase;
                Vec::new()
            }
            _ => Vec::new(),
        };
        entry.idle_settled = entry.phase == DocSyncPhase::Synced;
        self.sync_phase_candidates(doc_id);
        self.sync_pending_push_candidate(doc_id);
        staged
    }

    /// Return to idle when a remote load did not provide the missing baseline.
    pub fn on_empty_remote_load(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && entry.phase == DocSyncPhase::Synced
        {
            entry.phase = DocSyncPhase::Idle;
            entry.remote_baseline_known = false;
            entry.idle_settled = false;
        }
    }

    /// Request a full create only when a missing document has local changes.
    pub fn on_doc_not_found(&mut self, doc_id: &str, exists_locally: bool) -> bool {
        let entry = self.entry_mut(doc_id);
        entry.load_in_flight = false;
        entry.stale_reload_needed = false;
        entry.load_failed = false;
        entry.idle_settled = false;
        if matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. }) {
            return false;
        }
        if !exists_locally {
            entry.phase = DocSyncPhase::MissingOnServer;
            entry.needs_reconcile_push = false;
            self.sync_phase_candidates(doc_id);
            self.sync_pending_push_candidate(doc_id);
            return false;
        }
        let has_local_unpushed =
            entry.needs_push || entry.needs_reconcile() || !entry.in_flight_pushes.is_empty();
        if !has_local_unpushed {
            entry.phase = DocSyncPhase::MissingOnServer;
            self.sync_phase_candidates(doc_id);
            return false;
        }
        entry.phase = DocSyncPhase::Synced;
        let should_create = entry.needs_reconcile()
            || (!entry.remote_baseline_known && entry.in_flight_pushes.is_empty());
        entry.needs_reconcile_push = false;
        if should_create {
            entry.needs_push = true;
            entry.remote_baseline_known = true;
            self.sync_pending_push_candidate(doc_id);
        }
        self.sync_phase_candidates(doc_id);
        should_create
    }

    /// Apply the receipt of a specific push. Leave a gap pending until its receipt arrives.
    pub fn on_doc_update_pushed(&mut self, doc_id: &str, seq: u64, timestamp: i64) {
        self.acknowledge_push_inner(doc_id, seq, Some(timestamp));
    }

    /// Apply a durable receipt with no server timestamp.
    pub fn on_doc_receipt_acknowledged(&mut self, doc_id: &str, seq: u64) {
        self.acknowledge_push_inner(doc_id, seq, None);
    }

    fn acknowledge_push_inner(&mut self, doc_id: &str, seq: u64, timestamp: Option<i64>) {
        // A merged push acknowledges every update that it carries.
        #[cfg(feature = "cloud-sync")]
        let covers = self.take_push_covers(doc_id, seq);
        #[cfg(not(feature = "cloud-sync"))]
        let covers = Vec::new();
        let Some(entry) = self.entries.get_mut(doc_id) else {
            return;
        };
        if !entry.in_flight_pushes.contains(&seq) {
            return;
        }
        if let Some(timestamp) = timestamp {
            entry.advance_remote_ts(timestamp);
        }
        entry.remote_baseline_known = true;
        for acked in covers.into_iter().chain([seq]) {
            if entry.in_flight_pushes.contains(&acked) {
                entry.out_of_order_acks.insert(acked);
            }
        }
        entry.advance_acked_prefix();
        self.settle_acknowledged_pushes(doc_id);
    }

    /// True when neither the server nor the next flush still needs the open page of `doc_id`.
    pub(crate) fn can_evict_doc(&self, doc_id: &str) -> bool {
        #[cfg(feature = "cloud-sync")]
        if self.catalog.has_work(doc_id) {
            return false;
        }
        self.entries.get(doc_id).is_none_or(|entry| {
            !entry.has_pending_remote_push()
                && !entry.load_in_flight
                && !entry.load_failed
                && !entry.write_failed
                && !entry.stale_reload_needed
                && !entry.server_has_state
                && entry.abandoned_push_seq.is_none()
                && entry.out_of_order_acks.is_empty()
                && !matches!(
                    entry.phase,
                    DocSyncPhase::LoadingRemote { .. } | DocSyncPhase::PendingRemoteDelete { .. }
                )
        })
    }

    /// Return a clean page to `Idle` after its session closed. The entry keeps its push numbers
    /// and receipts, and the page loads its missing updates when it opens again.
    pub(crate) fn on_doc_evicted(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && entry.phase == DocSyncPhase::Synced
        {
            entry.phase = DocSyncPhase::Idle;
            entry.idle_settled = true;
        }
    }

    /// Record a server state that went to the store while the page was not open. The store holds
    /// it, but the page has no live subscription, so the entry never becomes `Synced` here.
    #[cfg(feature = "cloud-sync")]
    pub(super) fn on_cold_doc_persisted(&mut self, doc_id: &str, timestamp: i64) {
        self.on_doc_loaded(doc_id, timestamp);
        self.on_doc_evicted(doc_id);
    }

    /// Insert a late push whose SQLite row this session wrote.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn register_committed_push(&mut self, doc_id: &str, seq: u64) {
        let entry = self.entry_mut(doc_id);
        if seq
            <= entry
                .acked_push_seq
                .max(entry.abandoned_push_seq)
                .unwrap_or(0)
        {
            return;
        }
        let index = entry
            .in_flight_pushes
            .partition_point(|&pending| pending < seq);
        if entry.in_flight_pushes.get(index) != Some(&seq) {
            entry.in_flight_pushes.insert(index, seq);
        }
        entry.last_assigned_seq = entry.last_assigned_seq.max(seq);
        self.sync_pending_push_candidate(doc_id);
    }
}

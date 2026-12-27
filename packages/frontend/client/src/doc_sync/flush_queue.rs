//! Candidate-indexed flush, settlement, and delete-tombstone queues for [`DocSyncCoordinator`].

use std::collections::BTreeSet;

use super::{DocSyncCoordinator, DocSyncPhase};

fn sync_candidate(set: &mut BTreeSet<String>, doc_id: &str, active: bool) {
    if active && !set.contains(doc_id) {
        set.insert(doc_id.to_string());
    } else if !active {
        set.remove(doc_id);
    }
}

impl DocSyncCoordinator {
    pub(super) fn sync_pending_push_candidate(&mut self, doc_id: &str) {
        let active = self.entries.get(doc_id).is_some_and(|e| {
            e.has_pending_remote_push()
                && !matches!(e.phase, DocSyncPhase::PendingRemoteDelete { .. })
        });
        sync_candidate(&mut self.pending_push_candidates, doc_id, active);
    }

    pub(super) fn sync_phase_candidates(&mut self, doc_id: &str) {
        let entry = self.entries.get(doc_id);
        let phase = entry.map(|entry| &entry.phase);
        sync_candidate(
            &mut self.pending_delete_candidates,
            doc_id,
            matches!(
                phase,
                Some(DocSyncPhase::PendingRemoteDelete { acked: false, .. })
            ),
        );
        sync_candidate(
            &mut self.loading_candidates,
            doc_id,
            entry.is_some_and(|entry| {
                entry.load_in_flight
                    || entry.stale_reload_needed
                    || matches!(entry.phase, DocSyncPhase::LoadingRemote { .. })
            }),
        );
    }

    /// Documents with requests or receipts still outstanding, including evicted pages.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn outstanding_doc_ids(&self) -> impl Iterator<Item = &str> {
        self.pending_push_candidates
            .iter()
            .chain(&self.pending_delete_candidates)
            .chain(&self.acked_delete_candidates)
            .chain(&self.loading_candidates)
            .map(String::as_str)
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn is_progress_settled(&self, doc_id: &str, allow_missing: bool) -> bool {
        self.is_entry_settled_on_server(doc_id, true) == Some(true)
            || (allow_missing
                && self.entry(doc_id).is_some_and(|entry| {
                    entry.phase == DocSyncPhase::MissingOnServer && entry.has_no_remote_work()
                }))
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn progress_load_failed(&self, doc_id: &str) -> bool {
        self.entry(doc_id)
            .is_some_and(|entry| entry.load_failed && !entry.load_in_flight)
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn progress_write_failed(&self, doc_id: &str) -> bool {
        self.entry(doc_id).is_some_and(|entry| entry.write_failed)
    }

    #[cfg(feature = "cloud-sync")]
    pub(super) fn on_write_request_failed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.write_failed = true;
            entry.idle_settled = false;
        }
    }

    pub fn pending_push_doc_ids(&self) -> Vec<String> {
        if self.pending_push_candidates.is_empty() {
            return Vec::new();
        }
        self.pending_push_candidates
            .iter()
            .filter(|id| {
                self.entries.get(id.as_str()).is_some_and(|entry| {
                    entry.needs_push
                        && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
                })
            })
            .cloned()
            .collect()
    }

    /// Count updates outside the peer queue and deletes without a server acknowledgement.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn pending_unqueued_operation_count(&self) -> usize {
        let deletes = self.pending_delete_candidates.iter().filter(|id| {
            self.entries.get(id.as_str()).is_some_and(|entry| {
                matches!(
                    entry.phase,
                    DocSyncPhase::PendingRemoteDelete { acked: false, .. }
                )
            })
        });
        let pushes = self.pending_push_candidates.iter().filter(|id| {
            self.entries.get(id.as_str()).is_some_and(|entry| {
                entry.needs_push
                    && entry.in_flight_pushes.is_empty()
                    && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            })
        });
        deletes.count() + pushes.count() + self.held_push_count()
    }

    /// Restore pending remote deletes from storage.
    pub fn seed_persisted_delete_tombstones(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        for id in doc_ids {
            self.mark_permanently_deleted(&id);
        }
    }

    /// Seed acknowledged SQLite delete tombstones to block stale writes.
    pub fn seed_acked_local_delete_tombstones(&mut self, doc_ids: Vec<String>) {
        for id in doc_ids {
            if !self.is_permanently_deleted(&id) {
                self.mark_permanently_deleted(&id);
                self.entry_mut(&id).phase = DocSyncPhase::PendingRemoteDelete {
                    in_flight: false,
                    acked: true,
                    tombstone_cleared: true,
                };
                self.pending_delete_candidates.remove(&id);
            }
        }
    }

    pub(super) fn settle_acknowledged_pushes(&mut self, doc_id: &str) {
        let Some(entry) = self.entries.get_mut(doc_id) else {
            return;
        };
        if matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            || entry.needs_reconcile_push
        {
            return;
        }
        if let Some(barrier) = entry.reconcile_barrier_seq {
            if entry.acked_push_seq.is_none_or(|acked| acked < barrier)
                && !entry.out_of_order_acks.contains(&barrier)
            {
                return;
            }
            entry.reconcile_barrier_seq = None;
            entry.confirm_abandoned_pushes();
        }
        if entry.abandoned_push_seq.is_none() && entry.in_flight_pushes.is_empty() {
            entry.needs_push = false;
            entry.write_failed = false;
            entry.server_has_state = true;
            if entry.phase == DocSyncPhase::Synced && !entry.load_failed {
                entry.idle_settled = true;
            }
            self.pending_push_candidates.remove(doc_id);
            sync_candidate(&mut self.server_held_candidates, doc_id, true);
        }
    }

    /// Wait for the receipt of a reconciliation diff or full document create.
    pub fn record_reconcile_push_dispatched(&mut self, doc_id: &str) {
        let seq = self.queue_push(doc_id);
        let entry = self.entry_mut(doc_id);
        entry.needs_reconcile_push = false;
        entry.reconcile_barrier_seq = Some(seq);
    }

    /// Clear a reconciliation attempt that gave no content proof.
    pub fn clear_reconcile_push(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.needs_reconcile_push = false;
            entry.reconcile_barrier_seq = None;
            self.sync_pending_push_candidate(doc_id);
        }
    }

    /// Clear whole-document server proof for `doc_id` and drop it from the flush queue.
    pub fn clear_server_has_state(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.server_has_state = false;
        }
        self.server_held_candidates.remove(doc_id);
    }

    /// Record whole-document proof after a remote update to a clean document.
    pub fn mark_synced_with_remote_if_clean(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        if !entry.has_pending_remote_push()
            && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
        {
            entry.server_has_state = true;
            sync_candidate(&mut self.server_held_candidates, doc_id, true);
        }
    }

    /// A load with an empty local diff proves the abandoned writes reached the server.
    pub fn mark_push_clean_after_load(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        if matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. }) {
            return;
        }
        entry.needs_reconcile_push = false;
        entry.reconcile_barrier_seq = None;
        entry.confirm_abandoned_pushes();
        self.settle_acknowledged_pushes(doc_id);
    }

    /// True when `doc_id` has no local change that the server or the next flush still has to
    /// record.
    pub fn is_settled(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_none_or(|entry| !entry.has_pending_remote_push() && !entry.server_has_state)
    }

    pub fn mark_permanently_deleted(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        entry.phase = DocSyncPhase::PendingRemoteDelete {
            in_flight: false,
            acked: false,
            tombstone_cleared: false,
        };
        entry.load_in_flight = false;
        entry.load_failed = false;
        entry.write_failed = false;
        entry.idle_settled = false;
        entry.needs_push = false;
        entry.needs_reconcile_push = false;
        entry.reconcile_barrier_seq = None;
        entry.stale_reload_needed = false;
        entry.abandon_in_flight_pushes();
        entry.server_has_state = false;
        #[cfg(feature = "cloud-sync")]
        {
            self.drop_coalesced(doc_id);
            self.catalog.forget_deleted(doc_id);
        }
        self.pending_push_candidates.remove(doc_id);
        self.server_held_candidates.remove(doc_id);
        self.acked_delete_candidates.remove(doc_id);
        self.sync_phase_candidates(doc_id);
    }

    /// Stop syncing a document whose permission was revoked.
    pub fn on_doc_permission_revoked(&mut self, doc_id: &str) {
        #[cfg(feature = "cloud-sync")]
        self.catalog.revoke_doc(doc_id);
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_in_flight = false;
            entry.load_failed = true;
            entry.write_failed = false;
            entry.idle_settled = false;
            entry.stale_reload_needed = false;
            entry.abandon_in_flight_pushes();
            entry.server_has_state = false;
            entry.needs_push = false;
            entry.needs_reconcile_push = false;
            entry.reconcile_barrier_seq = None;
            match &mut entry.phase {
                DocSyncPhase::PendingRemoteDelete { in_flight, .. } => *in_flight = false,
                _ => entry.phase = DocSyncPhase::Idle,
            }
            self.server_held_candidates.remove(doc_id);
            self.pending_push_candidates.remove(doc_id);
            self.sync_phase_candidates(doc_id);
            #[cfg(feature = "cloud-sync")]
            self.drop_coalesced(doc_id);
        }
    }

    pub fn mark_delete_in_flight(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && let DocSyncPhase::PendingRemoteDelete { in_flight, .. } = &mut entry.phase
        {
            *in_flight = true;
        }
    }

    pub fn mark_delete_acked(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && let DocSyncPhase::PendingRemoteDelete {
                in_flight,
                acked,
                tombstone_cleared,
            } = &mut entry.phase
        {
            *in_flight = false;
            *acked = true;
            entry.write_failed = false;
            self.pending_delete_candidates.remove(doc_id);
            if !*tombstone_cleared {
                sync_candidate(&mut self.acked_delete_candidates, doc_id, true);
            }
        }
    }

    pub fn mark_delete_failed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && let DocSyncPhase::PendingRemoteDelete { in_flight, .. } = &mut entry.phase
        {
            *in_flight = false;
        }
    }

    pub fn pending_delete_doc_ids_to_dispatch(&self) -> Vec<String> {
        self.pending_delete_candidates
            .iter()
            .filter(|id| {
                self.entries.get(id.as_str()).is_some_and(|entry| {
                    matches!(
                        entry.phase,
                        DocSyncPhase::PendingRemoteDelete {
                            in_flight: false,
                            acked: false,
                            ..
                        }
                    )
                })
            })
            .cloned()
            .collect()
    }

    pub fn loading_doc_ids_to_dispatch(&self) -> Vec<String> {
        self.loading_candidates
            .iter()
            .filter(|id| {
                self.entries.get(id.as_str()).is_some_and(|entry| {
                    matches!(entry.phase, DocSyncPhase::LoadingRemote { .. })
                        && !entry.load_in_flight
                })
            })
            .cloned()
            .collect()
    }

    pub fn drain_acked_deletes_for_flush(&mut self) -> Vec<String> {
        if self.acked_delete_candidates.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for id in std::mem::take(&mut self.acked_delete_candidates) {
            if let Some(entry) = self.entries.get_mut(&id)
                && let DocSyncPhase::PendingRemoteDelete {
                    acked: true,
                    tombstone_cleared,
                    ..
                } = &mut entry.phase
                && !*tombstone_cleared
            {
                *tombstone_cleared = true;
                out.push(id);
            }
        }
        out
    }

    pub fn restore_acked_deletes_after_failed_flush(&mut self, doc_ids: Vec<String>) {
        for id in doc_ids {
            if let Some(entry) = self.entries.get_mut(&id)
                && let DocSyncPhase::PendingRemoteDelete {
                    acked: true,
                    tombstone_cleared,
                    ..
                } = &mut entry.phase
            {
                *tombstone_cleared = false;
                self.acked_delete_candidates.insert(id);
            }
        }
    }

    /// Take the documents whose whole in-memory state the server holds and that have no local
    /// change in flight, for the next flush to advance `peer_clocks.pushed_clock`.
    pub fn drain_server_held_docs(&mut self) -> Vec<String> {
        if self.server_held_candidates.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut keep = BTreeSet::new();
        for id in std::mem::take(&mut self.server_held_candidates) {
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            if !entry.server_has_state
                || matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            {
                continue;
            }
            if !entry.needs_push
                && !entry.needs_reconcile()
                && entry.reconcile_barrier_seq.is_none()
                && entry.in_flight_pushes.is_empty()
            {
                entry.server_has_state = false;
                out.push(id);
            } else {
                keep.insert(id);
            }
        }
        self.server_held_candidates = keep;
        out
    }

    pub fn restore_server_held_docs(&mut self, doc_ids: Vec<String>) {
        for id in doc_ids {
            if let Some(entry) = self.entries.get_mut(&id)
                && entry.in_flight_pushes.is_empty()
                && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            {
                entry.server_has_state = true;
                self.server_held_candidates.insert(id);
            }
        }
    }

    /// Reset load flags on disconnect. The peer retains pushes for replay. A revoked document stays
    /// revoked until the next connection is ready.
    pub fn on_disconnected(&mut self) {
        // A push of the lost connection holds no update back: the next edit goes out at once.
        #[cfg(feature = "cloud-sync")]
        self.clear_live_pushes();
        #[cfg(feature = "cloud-sync")]
        self.limited_loads.clear();
        self.invalidation.in_flight = false;
        self.invalidation.scheduled_at_ms = None;
        for entry in self.entries.values_mut() {
            entry.load_in_flight = false;
            entry.load_failed = false;
            entry.load_repair = super::LoadRepair::Available;
            entry.subscription_gap = false;
            entry.write_failed = false;
            entry.stale_reload_needed = false;
            match &mut entry.phase {
                DocSyncPhase::Synced => {
                    entry.phase = DocSyncPhase::Idle;
                }
                DocSyncPhase::LoadingRemote { staged_deltas } => {
                    staged_deltas.clear();
                }
                DocSyncPhase::PendingRemoteDelete { in_flight, .. } => {
                    *in_flight = false;
                }
                _ => {}
            }
        }
        self.loading_candidates
            .retain(|id| matches!(self.entries[id].phase, DocSyncPhase::LoadingRemote { .. }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_pending_push_doc_ids(coord: &DocSyncCoordinator) -> Vec<String> {
        coord
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.needs_push && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn assert_dispatch_matches_scan(coord: &DocSyncCoordinator) {
        let mut pending_deletes = BTreeSet::new();
        let mut loading = BTreeSet::new();
        let mut delete_dispatch = Vec::new();
        let mut load_dispatch = Vec::new();
        #[cfg(feature = "cloud-sync")]
        let mut unqueued = 0;
        for (id, entry) in &coord.entries {
            if entry.load_in_flight
                || entry.stale_reload_needed
                || matches!(entry.phase, DocSyncPhase::LoadingRemote { .. })
            {
                loading.insert(id.clone());
            }
            match entry.phase {
                DocSyncPhase::PendingRemoteDelete {
                    acked: false,
                    in_flight,
                    ..
                } => {
                    pending_deletes.insert(id.clone());
                    if !in_flight {
                        delete_dispatch.push(id.clone());
                    }
                }
                DocSyncPhase::LoadingRemote { .. } => {
                    if !entry.load_in_flight {
                        load_dispatch.push(id.clone());
                    }
                }
                _ => {}
            }
            #[cfg(feature = "cloud-sync")]
            {
                unqueued += usize::from(match entry.phase {
                    DocSyncPhase::PendingRemoteDelete { acked, .. } => !acked,
                    _ => entry.needs_push && entry.in_flight_pushes.is_empty(),
                });
            }
        }
        assert_eq!(coord.pending_delete_candidates, pending_deletes);
        assert_eq!(coord.loading_candidates, loading);
        assert_eq!(coord.pending_delete_doc_ids_to_dispatch(), delete_dispatch);
        assert_eq!(coord.loading_doc_ids_to_dispatch(), load_dispatch);
        assert_eq!(
            coord.pending_push_doc_ids(),
            reference_pending_push_doc_ids(coord)
        );
        #[cfg(feature = "cloud-sync")]
        assert_eq!(coord.pending_unqueued_operation_count(), unqueued);
    }

    #[test]
    fn candidate_sets_match_full_scan_after_each_load_delete_and_push_transition() {
        let mut coord = DocSyncCoordinator::new();
        let steps: &[fn(&mut DocSyncCoordinator)] = &[
            |c| c.seed_persisted_delete_tombstones(["z-delete".into(), "a-delete".into()]),
            |c| c.mark_delete_in_flight("a-delete"),
            |c| c.mark_delete_failed("a-delete"),
            |c| c.mark_delete_acked("a-delete"),
            |c| c.mark_permanently_deleted("b-load"),
            |c| {
                c.mark_local_write("b-load");
            },
            |c| assert_eq!(c.begin_remote_load("b-load"), Ok(true)),
            |c| assert_eq!(c.begin_remote_load("a-reset"), Ok(true)),
            |c| c.mark_load_in_flight("b-load"),
            |c| c.reset_sync(),
            |c| c.on_load_request_failed("b-load"),
            |c| c.mark_load_in_flight("b-load"),
            |c| c.on_disconnected(),
            |c| {
                c.on_doc_loaded("b-load", 101);
            },
            |c| c.on_doc_update_pushed("b-load", 1, 102),
            |c| assert_eq!(c.begin_remote_load("c-absent"), Ok(true)),
            |c| assert!(!c.on_doc_not_found("c-absent", false)),
            |c| assert_eq!(c.begin_remote_load("c-absent"), Err(())),
            |c| assert_eq!(c.begin_remote_load("d-clean"), Ok(true)),
            |c| assert!(!c.on_doc_not_found("d-clean", true)),
            |c| assert_eq!(c.begin_remote_load("e-dirty"), Ok(true)),
            |c| c.seed_unpushed_docs(["e-dirty".into()]),
            |c| assert!(c.on_doc_not_found("e-dirty", true)),
            |c| assert_eq!(c.begin_remote_load("f-delete"), Ok(true)),
            |c| c.mark_permanently_deleted("f-delete"),
            |c| assert!(!c.on_doc_not_found("f-delete", true)),
            |c| c.on_doc_permission_revoked("f-delete"),
            |c| assert_eq!(c.begin_remote_load("g-revoked"), Ok(true)),
            |c| c.on_doc_permission_revoked("g-revoked"),
            |c| assert_eq!(c.begin_remote_load("h-tombstone"), Ok(true)),
            |c| c.seed_acked_local_delete_tombstones(vec!["h-tombstone".into(), "z-delete".into()]),
        ];
        for step in steps {
            step(&mut coord);
            assert_dispatch_matches_scan(&coord);
        }
    }

    fn reference_acked_deletes(coord: &DocSyncCoordinator) -> Vec<String> {
        coord
            .entries
            .iter()
            .filter_map(|(id, entry)| match entry.phase {
                DocSyncPhase::PendingRemoteDelete {
                    acked: true,
                    tombstone_cleared: false,
                    ..
                } => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    fn reference_server_held(coord: &DocSyncCoordinator) -> Vec<String> {
        coord
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.server_has_state
                    && !entry.needs_push
                    && !entry.needs_reconcile()
                    && entry.reconcile_barrier_seq.is_none()
                    && entry.in_flight_pushes.is_empty()
                    && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    #[test]
    fn permission_revoked_clears_only_target_doc_candidates() {
        let mut coord = DocSyncCoordinator::new();
        for doc_id in ["doc-a", "doc-b", "doc-c"] {
            coord.mark_synced_with_remote_if_clean(doc_id);
        }
        let _ = coord.mark_local_write("doc-d");
        let _ = coord.mark_local_write("doc-e");

        coord.on_doc_permission_revoked("doc-b");
        coord.on_doc_permission_revoked("doc-d");

        assert_eq!(coord.drain_server_held_docs(), vec!["doc-a", "doc-c"]);
        assert_eq!(coord.pending_push_doc_ids(), vec!["doc-e"]);
        assert!(coord.drain_server_held_docs().is_empty());
    }

    #[test]
    fn disconnect_preserves_server_held_and_pending_push_candidates() {
        let mut coord = DocSyncCoordinator::new();
        coord.on_doc_loaded("doc-held", 100);
        coord.mark_synced_with_remote_if_clean("doc-held");
        let _ = coord.mark_local_write("doc-dirty");
        coord.mark_permanently_deleted("doc-del");
        coord.mark_delete_acked("doc-del");

        coord.on_disconnected();

        assert_eq!(coord.pending_push_doc_ids(), vec!["doc-dirty"]);
        assert_eq!(coord.drain_server_held_docs(), vec!["doc-held"]);
        assert_eq!(coord.drain_acked_deletes_for_flush(), vec!["doc-del"]);
    }

    #[test]
    fn settle_paths_and_clear_server_has_state_keep_candidates_exact() {
        let mut coord = DocSyncCoordinator::new();

        // Path 1: acknowledge_push_inner -> settle_acknowledged_pushes
        let seq = coord.mark_local_write("doc-ack");
        assert_eq!(coord.pending_push_doc_ids(), vec!["doc-ack"]);
        coord.on_doc_update_pushed("doc-ack", seq, 200);
        assert!(coord.pending_push_doc_ids().is_empty());

        // Path 2: mark_push_clean_after_load -> settle_acknowledged_pushes
        coord.seed_doc_local_seq("doc-load", 3);
        coord.seed_unpushed_docs(["doc-load".into()]);
        assert_eq!(coord.pending_push_doc_ids(), vec!["doc-load"]);
        coord.mark_push_clean_after_load("doc-load");
        assert!(coord.pending_push_doc_ids().is_empty());

        // Quarantine-style clear_server_has_state removes only the cleared doc.
        coord.clear_server_has_state("doc-load");
        assert_eq!(coord.drain_server_held_docs(), vec!["doc-ack"]);
        assert!(coord.drain_server_held_docs().is_empty());
    }

    #[test]
    fn mixed_1000_docs_candidate_queues_match_full_scan_reference() {
        let mut coord = DocSyncCoordinator::new();
        for i in 0..1_000usize {
            let id = format!("doc-{i:04}");
            match i % 10 {
                0 => {
                    coord.on_doc_loaded(&id, 1_000);
                }
                1 => {
                    let _ = coord.mark_local_write(&id);
                }
                2 => {
                    let seq = coord.mark_local_write(&id);
                    coord.on_doc_update_pushed(&id, seq, 1_001);
                }
                3 => {
                    coord.on_doc_loaded(&id, 1_000);
                    coord.mark_synced_with_remote_if_clean(&id);
                }
                4 => {
                    coord.seed_unpushed_docs([id.clone()]);
                    coord.mark_push_clean_after_load(&id);
                }
                5 => {
                    coord.mark_permanently_deleted(&id);
                    coord.mark_delete_acked(&id);
                }
                6 => {
                    coord.mark_permanently_deleted(&id);
                }
                7 => {
                    coord.seed_acked_local_delete_tombstones(vec![id.clone()]);
                }
                8 => {
                    coord.mark_synced_with_remote_if_clean(&id);
                    coord.on_doc_permission_revoked(&id);
                }
                _ => {
                    coord.restore_doc_pushes(&id, Some(1), &[2], &[]);
                }
            }
        }

        // Apply extra transitions across groups (disconnect, failed flush restore, clear, not_found).
        coord.on_disconnected();
        coord.clear_server_has_state("doc-0003");
        coord.on_remote_apply_failed("doc-0013");
        coord.seed_doc_local_seq("doc-0020", 1);
        coord.on_doc_loaded("doc-0020", 1_005);
        coord.on_doc_not_found("doc-0030", true);

        assert_dispatch_matches_scan(&coord);
        let expected_acked_del = reference_acked_deletes(&coord);
        let expected_held = reference_server_held(&coord);

        let drained_del = coord.drain_acked_deletes_for_flush();
        assert_eq!(drained_del, expected_acked_del);
        assert!(coord.drain_acked_deletes_for_flush().is_empty());

        let drained_held = coord.drain_server_held_docs();
        assert_eq!(drained_held, expected_held);
        assert!(coord.drain_server_held_docs().is_empty());

        // Restore failed flush and verify exact match again.
        coord.restore_acked_deletes_after_failed_flush(drained_del.clone());
        coord.restore_server_held_docs(drained_held.clone());
        assert_eq!(coord.drain_acked_deletes_for_flush(), expected_acked_del);
        assert_eq!(coord.drain_server_held_docs(), expected_held);
    }
}

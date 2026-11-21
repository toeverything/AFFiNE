//! Single per-document sync state machine (`DocSyncCoordinator` / `DocSyncEntry`) aligned with
//! Web `DocSyncPeer` and `CloudDocStorage` invalidation coalescing.
//!
//! Compiles on both native targets and `wasm32-unknown-unknown` with zero system wall-clock calls.

pub(crate) mod driver;
mod invalidation;
#[cfg(not(target_family = "wasm"))]
pub(crate) mod receipts;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) use driver::is_non_empty_update;

#[cfg(any(feature = "cloud-sync", not(target_family = "wasm"), test))]
pub(crate) fn parse_table_doc_id(
    doc_id: &str,
    user_id: &str,
) -> Option<affine_store::workspace_db::TableDocId> {
    affine_store::workspace_db::TableDocId::parse(doc_id, user_id)
}

/// Coalescing window for remote invalidations matching Web `CloudDocStorage` (50 ms).
pub const INVALIDATION_COALESCE_WINDOW_MS: i64 = 50;

/// Maximum number of broadcast updates staged per document while `LoadingRemote` is in flight.
pub const MAX_LOADING_STAGED_DELTAS: usize = 64;

/// Maximum total broadcast bytes staged per document while `LoadingRemote` is in flight.
pub const MAX_LOADING_STAGED_BYTES: usize = 1024 * 1024;

/// Lifecycle phase of a single managed document relative to the remote sync server.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum DocSyncPhase {
    /// Local or known document that has not completed initial handshake in this connection.
    #[default]
    Idle,
    /// Document is absent locally and waiting for a full baseline from document load.
    /// Broadcast updates arriving before `DocLoaded` are staged here and never written to SQLite
    /// until the complete baseline arrives.
    LoadingRemote { staged_deltas: Vec<Vec<u8>> },
    /// Initial pull/push handshake has completed in the current connection.
    Synced,
    /// Server returned `DOC_NOT_FOUND` and the document does not exist locally.
    MissingOnServer,
    /// Permanently deleted locally; document deletion is replayed until server-acknowledged and
    /// its durable SQLite tombstone is cleared in an atomic flush.
    PendingRemoteDelete {
        in_flight: bool,
        acked: bool,
        tombstone_cleared: bool,
    },
}

/// Unified sync state for one document (workspace root, `db$*` table, or subdocument).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DocSyncEntry {
    pub phase: DocSyncPhase,
    /// True while a document load request (or its preceding subscription) is in flight.
    pub load_in_flight: bool,
    /// Highest server timestamp observed for this document (`serverDocTimestamps` in Web).
    pub remote_ts: Option<i64>,
    /// True when local writes exist that have not yet been acknowledged by the server.
    pub needs_push: bool,
    /// True after cold-start recovery until initial `load-doc` reconciliation completes.
    pub needs_reconcile_push: bool,
    /// True once the server has confirmed this document's baseline in this session.
    pub remote_baseline_known: bool,
    /// FIFO queue of the sequence numbers of push requests in flight in the peer.
    pub in_flight_pushes: VecDeque<u64>,
    out_of_order_acks: BTreeSet<u64>,
    /// Sequence number of the newest push queued for this document.
    pub last_push_seq: Option<u64>,
    /// Highest sequence number assigned to this document across sessions.
    last_assigned_seq: u64,
    /// Every push of this document up to this sequence number is server-acknowledged.
    pub acked_push_seq: Option<u64>,
    /// End of the contiguous abandoned segment that still needs content proof.
    pub abandoned_push_seq: Option<u64>,
    /// Whole-document proof for the next SQLite flush.
    pub server_has_state: bool,
    /// Sequence number of a full reconciliation push that awaits its receipt.
    pub reconcile_barrier_seq: Option<u64>,
    /// Set when `DocTimestampsLoaded` reports a newer server timestamp while a load is already in
    /// flight, triggering a follow-up reload once the in-flight load finishes.
    pub stale_reload_needed: bool,
}

impl DocSyncEntry {
    pub fn unacked_pushes(&self) -> u32 {
        self.in_flight_pushes.len() as u32
    }

    /// Move the acknowledged prefix over every leading push whose receipt already arrived.
    fn advance_acked_prefix(&mut self) {
        while let Some(&first) = self.in_flight_pushes.front() {
            if first != self.acked_push_seq.unwrap_or(0).saturating_add(1)
                || !self.out_of_order_acks.remove(&first)
            {
                break;
            }
            self.in_flight_pushes.pop_front();
            self.acked_push_seq = Some(first);
        }
    }

    /// Drop the pushes in flight without an acknowledgement. They never prove a row.
    fn abandon_in_flight_pushes(&mut self) {
        let mut floor = self
            .acked_push_seq
            .max(self.abandoned_push_seq)
            .unwrap_or(0);
        for seq in self.in_flight_pushes.drain(..) {
            if seq == floor.saturating_add(1) {
                self.abandoned_push_seq = Some(seq);
                floor = seq;
            }
        }
        self.out_of_order_acks.clear();
    }

    fn confirm_abandoned_pushes(&mut self) {
        self.acked_push_seq = self.acked_push_seq.max(self.abandoned_push_seq.take());
        self.advance_acked_prefix();
    }

    fn needs_reconcile(&self) -> bool {
        self.needs_reconcile_push
            || (self.abandoned_push_seq.is_some() && self.reconcile_barrier_seq.is_none())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct InvalidationRepairState {
    scheduled_at_ms: Option<i64>,
    in_flight: bool,
    pending: bool,
}

/// Orthogonal per-document sync coordinator for [`crate::WorkspaceSession`].
#[derive(Clone, Debug, Default)]
pub struct DocSyncCoordinator {
    entries: BTreeMap<String, DocSyncEntry>,
    invalidation: InvalidationRepairState,
}

impl DocSyncCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entry(&self, doc_id: &str) -> Option<&DocSyncEntry> {
        self.entries.get(doc_id)
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    pub fn entry_mut(&mut self, doc_id: &str) -> &mut DocSyncEntry {
        self.entries.entry(doc_id.to_string()).or_default()
    }

    pub fn is_loading(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_some_and(|e| matches!(e.phase, DocSyncPhase::LoadingRemote { .. }))
    }

    pub fn is_load_in_flight(&self, doc_id: &str) -> bool {
        self.entries.get(doc_id).is_some_and(|e| e.load_in_flight)
    }

    pub fn is_missing_on_server(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_some_and(|e| e.phase == DocSyncPhase::MissingOnServer)
    }

    pub fn is_permanently_deleted(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_some_and(|e| matches!(e.phase, DocSyncPhase::PendingRemoteDelete { .. }))
    }

    pub fn is_synced(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_some_and(|e| e.phase == DocSyncPhase::Synced)
    }

    pub fn has_pending_push(&self, doc_id: &str) -> bool {
        self.entries.get(doc_id).is_some_and(|e| e.needs_push)
    }

    pub fn needs_reconcile_push(&self, doc_id: &str) -> bool {
        self.entries
            .get(doc_id)
            .is_some_and(DocSyncEntry::needs_reconcile)
    }

    /// True when the server has confirmed the push sequence through `seq`.
    pub fn is_push_acked(&self, doc_id: &str, seq: u64) -> bool {
        self.entry(doc_id)
            .and_then(|entry| entry.acked_push_seq)
            .is_some_and(|acked| seq <= acked)
    }

    /// True when push `seq` of `doc_id` left the queue without an acknowledgement.
    pub fn is_push_abandoned(&self, doc_id: &str, seq: u64) -> bool {
        self.entries.get(doc_id).is_none_or(|e| {
            e.abandoned_push_seq
                .is_some_and(|abandoned| seq <= abandoned)
                && e.acked_push_seq.is_none_or(|acked| seq > acked)
        })
    }

    pub fn pending_push_doc_ids(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, e)| {
                e.needs_push && !matches!(e.phase, DocSyncPhase::PendingRemoteDelete { .. })
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Count updates outside the peer queue and deletes without a server acknowledgement.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn pending_unqueued_operation_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| match entry.phase {
                DocSyncPhase::PendingRemoteDelete { acked, .. } => !acked,
                _ => entry.needs_push && entry.in_flight_pushes.is_empty(),
            })
            .count()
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
            }
        }
    }

    /// Schedule reconciliation for SQLite rows newer than the pushed clock.
    pub fn seed_unpushed_docs(&mut self, doc_ids: impl IntoIterator<Item = String>) {
        for id in doc_ids {
            let entry = self.entry_mut(&id);
            match entry.phase {
                DocSyncPhase::PendingRemoteDelete { .. } => continue,
                DocSyncPhase::MissingOnServer => entry.phase = DocSyncPhase::Idle,
                _ => {}
            }
            entry.needs_push = true;
            entry.needs_reconcile_push = true;
            entry.reconcile_barrier_seq = None;
            entry.server_has_state = false;
        }
    }

    /// The sequence number that the next push of `doc_id` takes. It does not reserve it.
    #[cfg(feature = "cloud-sync")]
    pub(crate) fn next_push_sequence(&self, doc_id: &str) -> u64 {
        self.entries
            .get(doc_id)
            .map_or(0, |entry| entry.last_assigned_seq)
            .saturating_add(1)
    }

    /// Reserve the contiguous sequence segment from a closed session.
    pub fn seed_doc_local_seq(&mut self, doc_id: &str, last_seq: u64) {
        let entry = self.entry_mut(doc_id);
        entry.last_assigned_seq = entry.last_assigned_seq.max(last_seq);
        if last_seq > entry.acked_push_seq.unwrap_or(0) {
            entry.abandoned_push_seq = entry.abandoned_push_seq.max(Some(last_seq));
        }
    }

    /// Restore the prefix, pending pushes, and out-of-order receipts from SQLite.
    pub fn restore_doc_pushes(
        &mut self,
        doc_id: &str,
        acked_seq: Option<u64>,
        pending_unacked: &[u64],
        out_of_order_acked: &[u64],
    ) {
        let entry = self.entry_mut(doc_id);
        let above_prefix = |seq: &u64| acked_seq.is_none_or(|acked| *seq > acked);
        let early: BTreeSet<u64> = out_of_order_acked
            .iter()
            .copied()
            .filter(above_prefix)
            .collect();
        let mut pending: Vec<u64> = pending_unacked
            .iter()
            .copied()
            .filter(above_prefix)
            .chain(early.iter().copied())
            .collect();
        pending.sort_unstable();
        pending.dedup();
        let highest = pending.last().copied().max(acked_seq).unwrap_or(0);
        entry.last_assigned_seq = entry.last_assigned_seq.max(highest);
        entry.acked_push_seq = entry.acked_push_seq.max(acked_seq);
        entry.out_of_order_acks = early;
        if let Some(&last) = pending.last() {
            entry.last_push_seq = Some(last);
        }
        entry.in_flight_pushes = pending.into();
        entry.advance_acked_prefix();
        if entry.in_flight_pushes.len() > entry.out_of_order_acks.len() {
            entry.needs_push = true;
            entry.server_has_state = false;
        }
    }

    fn queue_push(&mut self, doc_id: &str) -> u64 {
        let entry = self.entry_mut(doc_id);
        let seq = entry.last_assigned_seq.saturating_add(1);
        entry.last_assigned_seq = seq;
        entry.in_flight_pushes.push_back(seq);
        entry.last_push_seq = Some(seq);
        entry.server_has_state = false;
        seq
    }

    /// Record a pushed local mutation on `doc_id` and return the sequence number of its push.
    pub fn mark_local_write(&mut self, doc_id: &str) -> u64 {
        let entry = self.entry_mut(doc_id);
        if matches!(entry.phase, DocSyncPhase::MissingOnServer) {
            entry.phase = DocSyncPhase::Idle;
        }
        entry.needs_push = true;
        self.queue_push(doc_id)
    }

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
        }
        Ok(!entry.load_in_flight)
    }

    pub fn mark_load_in_flight(&mut self, doc_id: &str) {
        self.entry_mut(doc_id).load_in_flight = true;
    }

    pub fn mark_stale_reload_needed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.stale_reload_needed = true;
        }
    }

    pub fn take_stale_reload_needed(&mut self, doc_id: &str) -> bool {
        self.entries
            .get_mut(doc_id)
            .is_some_and(|e| std::mem::replace(&mut e.stale_reload_needed, false))
    }

    pub fn on_load_request_failed(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_in_flight = false;
            entry.stale_reload_needed = false;
            if let DocSyncPhase::LoadingRemote { staged_deltas } = &mut entry.phase {
                staged_deltas.clear();
            }
        }
    }

    pub fn record_remote_timestamp(&mut self, doc_id: &str, timestamp: i64) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.remote_ts = Some(
                entry
                    .remote_ts
                    .map_or(timestamp, |prev| prev.max(timestamp)),
            );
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
        entry.server_has_state = false;
        if entry.phase == DocSyncPhase::Synced {
            entry.phase = DocSyncPhase::Idle;
        }
    }

    /// Transition `doc_id` on a peer load response, returning any staged broadcast deltas
    /// accumulated while `LoadingRemote`.
    pub fn on_doc_loaded(&mut self, doc_id: &str, timestamp: i64) -> Vec<Vec<u8>> {
        let entry = self.entry_mut(doc_id);
        entry.load_in_flight = false;
        entry.remote_baseline_known = true;
        entry.remote_ts = Some(
            entry
                .remote_ts
                .map_or(timestamp, |prev| prev.max(timestamp)),
        );
        entry.needs_push |= entry.abandoned_push_seq.is_some();
        let prev_phase = std::mem::replace(&mut entry.phase, DocSyncPhase::Synced);
        match prev_phase {
            DocSyncPhase::LoadingRemote { staged_deltas } => staged_deltas,
            DocSyncPhase::PendingRemoteDelete { .. } => {
                entry.phase = prev_phase;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Return to idle when a remote load did not provide the missing baseline.
    pub fn on_empty_remote_load(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id)
            && entry.phase == DocSyncPhase::Synced
        {
            entry.phase = DocSyncPhase::Idle;
            entry.remote_baseline_known = false;
        }
    }

    /// Request a full create only when a missing document has local changes.
    pub fn on_doc_not_found(&mut self, doc_id: &str, exists_locally: bool) -> bool {
        let entry = self.entry_mut(doc_id);
        entry.load_in_flight = false;
        entry.stale_reload_needed = false;
        if matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. }) {
            return false;
        }
        if !exists_locally {
            entry.phase = DocSyncPhase::MissingOnServer;
            entry.needs_reconcile_push = false;
            return false;
        }
        let has_local_unpushed =
            entry.needs_push || entry.needs_reconcile() || !entry.in_flight_pushes.is_empty();
        if !has_local_unpushed {
            entry.phase = DocSyncPhase::MissingOnServer;
            return false;
        }
        entry.phase = DocSyncPhase::Synced;
        let should_create = entry.needs_reconcile()
            || (!entry.remote_baseline_known && entry.in_flight_pushes.is_empty());
        entry.needs_reconcile_push = false;
        if should_create {
            entry.needs_push = true;
            entry.remote_baseline_known = true;
        }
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
        let Some(entry) = self.entries.get_mut(doc_id) else {
            return;
        };
        if !entry.in_flight_pushes.contains(&seq) {
            return;
        }
        if let Some(timestamp) = timestamp {
            entry.remote_ts = Some(
                entry
                    .remote_ts
                    .map_or(timestamp, |prev| prev.max(timestamp)),
            );
        }
        entry.remote_baseline_known = true;
        entry.out_of_order_acks.insert(seq);
        entry.advance_acked_prefix();
        Self::settle_acknowledged_pushes(entry);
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
    }

    fn settle_acknowledged_pushes(entry: &mut DocSyncEntry) {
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
            entry.server_has_state = true;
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
        }
    }

    /// Record whole-document proof after a remote update to a clean document.
    pub fn mark_synced_with_remote_if_clean(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        if !entry.needs_push
            && !entry.needs_reconcile()
            && entry.reconcile_barrier_seq.is_none()
            && entry.in_flight_pushes.is_empty()
            && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
        {
            entry.server_has_state = true;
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
        Self::settle_acknowledged_pushes(entry);
    }

    /// True when `doc_id` has no local change that the server or the next flush still has to
    /// record.
    pub fn is_settled(&self, doc_id: &str) -> bool {
        self.entries.get(doc_id).is_none_or(|e| {
            !e.needs_push
                && !e.needs_reconcile()
                && e.reconcile_barrier_seq.is_none()
                && e.in_flight_pushes.is_empty()
                && !e.server_has_state
        })
    }

    pub fn mark_permanently_deleted(&mut self, doc_id: &str) {
        let entry = self.entry_mut(doc_id);
        entry.phase = DocSyncPhase::PendingRemoteDelete {
            in_flight: false,
            acked: false,
            tombstone_cleared: false,
        };
        entry.load_in_flight = false;
        entry.needs_push = false;
        entry.needs_reconcile_push = false;
        entry.reconcile_barrier_seq = None;
        entry.stale_reload_needed = false;
        entry.abandon_in_flight_pushes();
        entry.server_has_state = false;
    }

    /// Stop syncing a document whose permission was revoked.
    pub fn on_doc_permission_revoked(&mut self, doc_id: &str) {
        if let Some(entry) = self.entries.get_mut(doc_id) {
            entry.load_in_flight = false;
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
                in_flight, acked, ..
            } = &mut entry.phase
        {
            *in_flight = false;
            *acked = true;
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
        self.entries
            .iter()
            .filter_map(|(id, e)| match e.phase {
                DocSyncPhase::PendingRemoteDelete {
                    in_flight: false,
                    acked: false,
                    ..
                } => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn loading_doc_ids_to_dispatch(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter_map(|(id, e)| {
                if matches!(e.phase, DocSyncPhase::LoadingRemote { .. }) && !e.load_in_flight {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn drain_acked_deletes_for_flush(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (id, entry) in &mut self.entries {
            if let DocSyncPhase::PendingRemoteDelete {
                acked: true,
                tombstone_cleared,
                ..
            } = &mut entry.phase
                && !*tombstone_cleared
            {
                *tombstone_cleared = true;
                out.push(id.clone());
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
            }
        }
    }

    /// Take the documents whose whole in-memory state the server holds and that have no local
    /// change in flight, for the next flush to advance `peer_clocks.pushed_clock`.
    pub fn drain_server_held_docs(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (id, entry) in &mut self.entries {
            if entry.server_has_state
                && !entry.needs_push
                && !entry.needs_reconcile()
                && entry.reconcile_barrier_seq.is_none()
                && entry.in_flight_pushes.is_empty()
                && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            {
                entry.server_has_state = false;
                out.push(id.clone());
            }
        }
        out
    }

    pub fn restore_server_held_docs(&mut self, doc_ids: Vec<String>) {
        for id in doc_ids {
            if let Some(entry) = self.entries.get_mut(&id)
                && entry.in_flight_pushes.is_empty()
                && !matches!(entry.phase, DocSyncPhase::PendingRemoteDelete { .. })
            {
                entry.server_has_state = true;
            }
        }
    }

    /// Reset load flags on disconnect. The peer retains pushes for replay.
    pub fn on_disconnected(&mut self) {
        self.invalidation.in_flight = false;
        self.invalidation.scheduled_at_ms = None;
        for entry in self.entries.values_mut() {
            entry.load_in_flight = false;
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
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;

    #[test]
    fn exact_receipt_never_proves_another_document_or_crosses_a_gap() {
        let mut coordinator = DocSyncCoordinator::new();
        let first = coordinator.mark_local_write("a");
        let independent = coordinator.mark_local_write("b");
        let last = coordinator.mark_local_write("a");

        // Sequence numbers are per document, so a receipt names a push only with its document.
        for (doc, seq) in [
            ("unknown", first),
            ("a", last + 1),
            ("a", last),
            ("a", last),
        ] {
            coordinator.on_doc_update_pushed(doc, seq, 100);
        }
        for seq in [first, last] {
            assert!(!coordinator.is_push_acked("a", seq));
        }
        assert!(!coordinator.is_push_acked("b", independent));
        coordinator.on_doc_update_pushed("a", first, 110);
        assert!(coordinator.is_push_acked("a", first));
        assert!(coordinator.is_push_acked("a", last));
        assert!(!coordinator.is_push_acked("b", independent));
    }

    #[test]
    fn each_document_numbers_its_pushes_densely_from_one_across_reopens() {
        let mut coordinator = DocSyncCoordinator::new();
        let writes: Vec<_> = ["a", "b", "a", "b"]
            .into_iter()
            .map(|doc| (doc, coordinator.mark_local_write(doc)))
            .collect();
        assert_eq!(writes, vec![("a", 1), ("b", 1), ("a", 2), ("b", 2)]);

        // Receipts out of order never move a document past a gap.
        coordinator.on_doc_update_pushed("a", 2, 100);
        coordinator.on_doc_update_pushed("b", 2, 100);
        let acked = |c: &DocSyncCoordinator, doc: &str| c.entry(doc).and_then(|e| e.acked_push_seq);
        assert_eq!(
            (acked(&coordinator, "a"), acked(&coordinator, "b")),
            (None, None)
        );
        coordinator.on_doc_update_pushed("a", 1, 101);
        assert_eq!(
            (acked(&coordinator, "a"), acked(&coordinator, "b")),
            (Some(2), None)
        );
        coordinator.on_doc_update_pushed("b", 1, 102);
        assert_eq!(acked(&coordinator, "b"), Some(2));

        // A reopened session continues after the highest sequence that storage recorded.
        let mut reopened = DocSyncCoordinator::new();
        reopened.seed_doc_local_seq("a", 2);
        reopened.seed_doc_local_seq("a", 1);
        assert_eq!(reopened.mark_local_write("a"), 3);
        assert_eq!(reopened.mark_local_write("b"), 1);
    }

    #[test]
    fn abandoned_writes_need_a_reconciliation_receipt_or_a_clean_load() {
        for revoked in [false, true] {
            for clean_load in [false, true] {
                let mut coordinator = DocSyncCoordinator::new();
                coordinator.restore_doc_pushes("doc", Some(1), &[], &[]);
                if revoked {
                    assert_eq!(coordinator.mark_local_write("doc"), 2);
                    coordinator.on_doc_permission_revoked("doc");
                    assert!(!coordinator.has_pending_push("doc"));
                } else {
                    coordinator.seed_doc_local_seq("doc", 2);
                    coordinator.seed_unpushed_docs(["doc".into()]);
                }
                assert_eq!(coordinator.mark_local_write("doc"), 3);
                coordinator.on_disconnected();
                coordinator.on_doc_update_pushed("doc", 3, 300);
                assert!(coordinator.is_push_acked("doc", 1));
                assert!(coordinator.is_push_abandoned("doc", 2));
                assert!(!coordinator.is_push_acked("doc", 3));
                assert!(coordinator.needs_reconcile_push("doc"));

                coordinator.on_doc_loaded("doc", 300);
                if clean_load {
                    coordinator.mark_push_clean_after_load("doc");
                } else {
                    coordinator.record_reconcile_push_dispatched("doc");
                    assert!(!coordinator.is_push_acked("doc", 3));
                    coordinator.on_doc_update_pushed("doc", 4, 400);
                    assert!(coordinator.is_push_acked("doc", 4));
                }
                assert_eq!(coordinator.entry("doc").unwrap().abandoned_push_seq, None);
                assert!(coordinator.is_push_acked("doc", 2));
                assert!(coordinator.is_push_acked("doc", 3));
                assert!(!coordinator.has_pending_push("doc"));
            }
        }
    }

    #[test]
    fn a_reopen_counts_early_receipts_outside_the_pending_list() {
        // Storage lists 3 only as an early receipt, not as a pending push.
        let mut reopened = DocSyncCoordinator::new();
        reopened.restore_doc_pushes("a", Some(1), &[2], &[3]);
        assert_eq!(reopened.mark_local_write("a"), 4);
        reopened.on_doc_update_pushed("a", 2, 100);
        let acked = reopened.entry("a").and_then(|e| e.acked_push_seq);
        assert_eq!(acked, Some(3));
        assert!(!reopened.is_push_acked("a", 4));
    }

    #[test]
    fn a_reopen_continues_after_the_highest_sequence_and_keeps_early_receipts() {
        // Pushes 1, 2, and 3 went out. 1 and 3 have receipts, so storage proves only 1.
        let mut reopened = DocSyncCoordinator::new();
        reopened.restore_doc_pushes("a", Some(1), &[2, 3], &[3]);
        let acked = |c: &DocSyncCoordinator| c.entry("a").and_then(|e| e.acked_push_seq);
        assert_eq!(acked(&reopened), Some(1));
        assert_eq!(reopened.mark_local_write("a"), 4);
        reopened.on_doc_update_pushed("a", 2, 100);
        assert_eq!(acked(&reopened), Some(3));
        assert!(!reopened.is_push_acked("a", 4));
        reopened.on_doc_update_pushed("a", 4, 101);
        assert_eq!(acked(&reopened), Some(4));
        assert!(
            reopened
                .entry("a")
                .is_some_and(|e| e.in_flight_pushes.is_empty())
        );
    }
}

//! Track directory pulls independently of hydrated documents.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(super) const LOAD_LIMIT: usize = 4;
pub(super) const BACKGROUND_LIMIT: usize = LOAD_LIMIT - 1;
pub(super) const MAX_COLD_UPDATE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const INVENTORY_INTERVAL_MS: i64 = 60_000;
pub(super) const READY_AT: i64 = i64::MIN + 1;

/// One write awaiting a storage transaction. An empty update carries only the receipt of a
/// foreground load whose remote rows are in the normal write queue.
#[derive(Clone, Debug)]
pub struct CatalogDocWrite {
    pub doc_id: String,
    pub timestamp_ms: i64,
    pub update_v1: Arc<[u8]>,
    ticket: u64,
    permission_epoch: u64,
    session: Arc<()>,
    pub foreground: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoadOwner {
    Foreground { full: bool },
    Cold,
    Promoted,
    Cancelling,
}

/// Durable receipts that the store must invalidate before the next catalogue write.
#[derive(Clone, Debug, Default)]
pub struct CatalogInvalidation {
    pub all: bool,
    pub documents: BTreeSet<String>,
    generation: u64,
    session: Arc<()>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CatalogSyncScheduler {
    pub(super) enabled: bool,
    pub(super) paused: bool,
    pub(super) inventory: Option<BTreeMap<String, i64>>,
    pub(super) inventory_due_ms: Option<i64>,
    pub(super) inventory_failed: bool,
    pub(super) periodic_inventory: bool,
    pub(super) root_revision: Option<u64>,
    pub(super) foreground: BTreeSet<(u8, String)>,
    pub(super) held: BTreeSet<String>,
    pub(super) loads: BTreeMap<String, LoadOwner>,
    wanted: BTreeMap<String, i64>,
    trashed: BTreeSet<String>,
    committed: BTreeMap<String, i64>,
    queued: BTreeSet<(i64, String)>,
    deadlines: BTreeMap<String, i64>,
    throttled_until_ms: Option<i64>,
    failures: BTreeSet<String>,
    pub(super) permission_blocked: BTreeSet<String>,
    pub(super) web_waiting_for_disk: BTreeSet<String>,
    attempts: BTreeMap<String, u8>,
    writes: BTreeMap<String, CatalogDocWrite>,
    invalidation: CatalogInvalidation,
    ticket: u64,
    permission_epoch: u64,
    settled: usize,
}

impl CatalogSyncScheduler {
    pub(super) fn initialize(&mut self, clocks: impl IntoIterator<Item = (String, i64)>) {
        if !self.enabled {
            self.committed.extend(clocks);
            self.enabled = true;
            self.root_revision = None;
        }
    }

    pub(super) fn ready(&self) -> bool {
        self.inventory.is_some() && self.root_revision.is_some()
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.settled, self.wanted.len())
    }

    pub(super) fn failed(&self) -> bool {
        self.inventory_failed
            || !self.failures.is_empty()
            || !self.invalidation.documents.is_empty()
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.wanted.contains_key(id)
    }

    pub(super) fn settled(&self, id: &str) -> bool {
        self.wanted
            .get(id)
            .is_some_and(|target| self.committed.get(id).is_some_and(|clock| clock >= target))
    }

    /// Root changes and inventory responses are the only full catalog passes.
    pub(super) fn replace_targets(
        &mut self,
        target: BTreeMap<String, i64>,
        trashed: BTreeSet<String>,
    ) {
        for (id, owner) in &mut self.loads {
            if *owner == LoadOwner::Cold && !target.contains_key(id) {
                *owner = LoadOwner::Cancelling;
            }
        }
        self.writes
            .retain(|id, write| write.foreground || target.contains_key(id));
        let previous = std::mem::replace(&mut self.wanted, target);
        self.failures.retain(|id| self.wanted.contains_key(id));
        let previous_trash = std::mem::replace(&mut self.trashed, trashed);
        let deadlines = std::mem::take(&mut self.deadlines);
        self.attempts
            .retain(|id, _| previous.get(id) == self.wanted.get(id));
        self.settled = 0;
        self.queued.clear();
        let targets: Vec<_> = self.wanted.keys().cloned().collect();
        for id in targets {
            if self.settled(&id) {
                self.settled += 1;
            } else {
                let deadline = if previous_trash.contains(&id) {
                    i64::MIN
                } else if previous.get(&id) == self.wanted.get(&id) {
                    deadlines.get(&id).copied().unwrap_or(READY_AT)
                } else {
                    READY_AT
                };
                self.enqueue(&id, deadline);
            }
        }
    }

    pub(super) fn set_inventory(&mut self, inventory: BTreeMap<String, i64>, now_ms: i64) {
        self.permission_blocked
            .retain(|id| !inventory.contains_key(id) || self.invalidation.documents.contains(id));
        self.inventory = Some(inventory);
        self.inventory_failed = false;
        self.periodic_inventory = false;
        self.inventory_due_ms = Some(now_ms.saturating_add(INVENTORY_INTERVAL_MS));
        self.root_revision = None;
        self.failures
            .retain(|id| self.invalidation.documents.contains(id));
    }

    pub(super) fn enqueue(&mut self, id: &str, deadline: i64) {
        if self.contains(id)
            && !self.settled(id)
            && !self.failures.contains(id)
            && !self.permission_blocked.contains(id)
            && !self.loads.contains_key(id)
            && !self.writes.contains_key(id)
        {
            self.remove_queue(id);
            self.deadlines.insert(id.to_owned(), deadline);
            self.queued.insert((deadline, id.to_owned()));
        }
    }

    pub(super) fn remove_queue(&mut self, id: &str) {
        if let Some(deadline) = self.deadlines.remove(id) {
            self.queued.remove(&(deadline, id.to_owned()));
        }
    }

    pub(super) fn next_cold(&mut self, now_ms: i64) -> Option<String> {
        if !self.enabled
            || self.paused
            || !self.ready()
            || self.invalidation.all
            || self.throttled_until_ms.is_some_and(|until| now_ms < until)
            || self.loads.len() >= LOAD_LIMIT
            || self
                .loads
                .values()
                .filter(|owner| !matches!(owner, LoadOwner::Foreground { .. }))
                .count()
                + self
                    .writes
                    .values()
                    .filter(|write| !write.foreground)
                    .count()
                >= BACKGROUND_LIMIT
        {
            return None;
        }
        let (deadline, _) = self.queued.first()?;
        if *deadline > now_ms {
            return None;
        }
        let (_, id) = self.queued.pop_first()?;
        self.deadlines.remove(&id);
        Some(id)
    }

    pub(super) fn retry(&mut self, id: &str, now_ms: i64, retry_after_ms: Option<u64>) {
        if !self.contains(id) {
            return;
        }
        let attempt = self.attempts.entry(id.to_owned()).or_default();
        *attempt = attempt.saturating_add(1);
        let backoff = (250i64 << (*attempt).min(7)).min(30_000);
        let jitter = id.bytes().fold(u32::from(*attempt), |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u32::from(byte))
        }) % 251;
        let delay = backoff
            .saturating_add(i64::from(jitter))
            .max(retry_after_ms.map_or(0, |ms| i64::try_from(ms).unwrap_or(i64::MAX)));
        let deadline = now_ms.saturating_add(delay);
        self.enqueue(id, deadline);
        if retry_after_ms.is_some() {
            self.throttled_until_ms = Some(
                self.throttled_until_ms
                    .map_or(deadline, |old| old.max(deadline)),
            );
        }
    }

    pub(super) fn fail(&mut self, id: &str) {
        if self.contains(id) {
            self.failures.insert(id.to_owned());
            self.remove_queue(id);
        }
    }

    pub(super) fn queue_write(
        &mut self,
        id: &str,
        timestamp_ms: i64,
        bytes: &[u8],
        foreground: bool,
    ) {
        if !self.enabled
            || (!foreground && !self.contains(id))
            || self
                .committed
                .get(id)
                .is_some_and(|&clock| clock >= timestamp_ms)
            || (!foreground && self.failures.contains(id))
            || self.permission_blocked.contains(id)
            || self
                .writes
                .get(id)
                .is_some_and(|write| write.timestamp_ms > timestamp_ms)
        {
            return;
        }
        self.failures.remove(id);
        self.remove_queue(id);
        self.ticket = self.ticket.wrapping_add(1);
        self.writes.insert(
            id.to_owned(),
            CatalogDocWrite {
                doc_id: id.to_owned(),
                timestamp_ms,
                update_v1: Arc::from(bytes),
                ticket: self.ticket,
                permission_epoch: self.permission_epoch,
                session: Arc::clone(&self.invalidation.session),
                foreground,
            },
        );
    }

    /// True while a load, a queued foreground load, or a write of the document is not finished.
    pub(super) fn has_work(&self, id: &str) -> bool {
        self.loads.contains_key(id)
            || self.foreground.iter().any(|(_, queued)| queued == id)
            || self.writes().any(|write| write.doc_id == id)
    }

    pub(super) fn writes(&self) -> impl Iterator<Item = &CatalogDocWrite> {
        self.writes.values()
    }

    pub(super) fn confirm(&mut self, write: &CatalogDocWrite) -> bool {
        let id = &write.doc_id;
        if !self.remove_write(write) {
            return false;
        }
        let was_settled = self.settled(id);
        let clock = self
            .committed
            .entry(id.clone())
            .or_insert(write.timestamp_ms);
        *clock = (*clock).max(write.timestamp_ms);
        if !was_settled && self.settled(id) {
            self.settled += 1;
            self.remove_queue(id);
        } else {
            self.enqueue(id, READY_AT);
        }
        self.attempts.remove(id);
        true
    }

    pub(super) fn remove_write(&mut self, write: &CatalogDocWrite) -> bool {
        if Arc::ptr_eq(&write.session, &self.invalidation.session)
            && write.permission_epoch == self.permission_epoch
            && self
                .writes
                .get(&write.doc_id)
                .is_some_and(|current| current.ticket == write.ticket)
        {
            self.writes.remove(&write.doc_id);
            true
        } else {
            false
        }
    }

    pub(super) fn revoke_doc(&mut self, id: &str) {
        if self.settled(id) {
            self.settled -= 1;
        }
        self.committed.remove(id);
        self.writes.remove(id);
        self.permission_blocked.insert(id.to_owned());
        self.invalidation.generation = self.invalidation.generation.wrapping_add(1);
        self.invalidation.documents.insert(id.to_owned());
        self.fail(id);
    }

    pub(super) fn forget_deleted(&mut self, id: &str) {
        self.settled -= usize::from(self.settled(id));
        self.wanted.remove(id);
        self.committed.remove(id);
        self.writes.remove(id);
        self.loads.remove(id);
        self.failures.remove(id);
        self.attempts.remove(id);
        self.remove_queue(id);
    }

    pub(super) fn invalidate_scope(&mut self, revoked: bool) {
        self.permission_epoch = self.permission_epoch.wrapping_add(1);
        self.inventory = None;
        self.inventory_due_ms = None;
        self.root_revision = None;
        self.queued.clear();
        self.deadlines.clear();
        self.writes.clear();
        self.foreground.clear();
        for owner in self.loads.values_mut() {
            *owner = LoadOwner::Cancelling;
        }
        if revoked {
            self.committed.clear();
            self.settled = 0;
            self.invalidation.generation = self.invalidation.generation.wrapping_add(1);
            self.invalidation.all = true;
            self.invalidation.documents.clear();
        }
    }

    pub(super) fn pause_cold(&mut self) {
        for owner in self.loads.values_mut() {
            if *owner == LoadOwner::Cold {
                *owner = LoadOwner::Cancelling;
            }
        }
        self.writes.retain(|_, write| write.foreground);
    }

    pub(super) fn disconnect(&mut self) {
        self.inventory = None;
        self.inventory_due_ms = None;
        self.root_revision = None;
        self.inventory_failed = false;
        self.periodic_inventory = false;
        self.foreground.clear();
        self.loads.clear();
    }

    pub(super) fn invalidation(&self) -> &CatalogInvalidation {
        &self.invalidation
    }

    pub(super) fn confirm_invalidation(&mut self, committed: &CatalogInvalidation) {
        if !Arc::ptr_eq(&committed.session, &self.invalidation.session)
            || committed.generation != self.invalidation.generation
        {
            return;
        }
        if committed.all {
            self.invalidation.all = false;
        }
        self.invalidation
            .documents
            .retain(|id| !committed.documents.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_page_runs_before_the_existing_background_queue() {
        let mut scheduler = CatalogSyncScheduler::default();
        scheduler.initialize([]);
        scheduler.set_inventory(BTreeMap::from([("a".into(), 10), ("z".into(), 10)]), 0);
        scheduler.replace_targets(
            BTreeMap::from([("a".into(), 10)]),
            BTreeSet::from(["z".into()]),
        );
        scheduler.replace_targets(
            BTreeMap::from([("a".into(), 10), ("z".into(), 10)]),
            BTreeSet::new(),
        );
        scheduler.root_revision = Some(2);
        assert_eq!(scheduler.next_cold(1).as_deref(), Some("z"));
        assert_eq!(scheduler.next_cold(1).as_deref(), Some("a"));
    }
}

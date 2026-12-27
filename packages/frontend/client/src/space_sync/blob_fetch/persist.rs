//! Durable persistence handoff and two-phase write batching for workspace blobs.

use std::{collections::BTreeMap, sync::Arc};

use crate::session::WorkspaceSession;

use super::PendingBlobWriteBatch;

impl WorkspaceSession {
    /// Whether a cloud blob or its upload receipt still needs a store write or commit.
    pub fn has_pending_blob_writes(&self) -> bool {
        !self.unpersisted_blobs.is_empty()
            || !self.fetched_blobs.unpersisted.is_empty()
            || !self.fetched_blobs.in_flight_persists.is_empty()
            || !self.fetched_blobs.in_flight_local_blobs.is_empty()
            || !self.fetched_blobs.unrecorded_receipts.is_empty()
            || !self.fetched_blobs.in_flight_receipts.is_empty()
            || self.blob_prefetch.staging.has_pending()
    }

    /// Take the blobs of this device that the local store must write, with their media types.
    /// Hosts whose store writes go through a queue of their own call this; the SQLite store
    /// writes them in its flush.
    pub fn take_unpersisted_local_blobs(&mut self) -> Vec<(String, String, Arc<Vec<u8>>)> {
        std::mem::take(&mut self.unpersisted_blobs)
            .into_iter()
            .filter_map(|key| {
                let (record, bytes) = self.blobs.get(&key)?;
                Some((key, record.mime_type.clone(), bytes.clone()))
            })
            .collect()
    }

    /// Take the fetched blobs that the local store must write, with their bytes.
    pub fn take_unpersisted_fetched_blobs(&mut self) -> Vec<(String, Arc<Vec<u8>>)> {
        let fetched = &mut self.fetched_blobs;
        std::mem::take(&mut fetched.unpersisted)
            .into_iter()
            .filter_map(|key| {
                let bytes = fetched.bytes.get(&key)?.clone();
                Some((key, bytes))
            })
            .collect()
    }

    /// Take the upload receipts that the local store must record, with their time.
    pub fn take_unrecorded_blob_receipts(&mut self) -> Vec<(String, i64)> {
        std::mem::take(&mut self.fetched_blobs.unrecorded_receipts)
            .into_iter()
            .collect()
    }

    /// Put back fetched blobs and receipts whose local store write failed.
    pub fn requeue_blob_writes(
        &mut self,
        blobs: &[(String, Arc<Vec<u8>>)],
        receipts: &[(String, i64)],
    ) {
        let fetched = &mut self.fetched_blobs;
        for (key, bytes) in blobs {
            if !fetched.bytes.contains_key(key) {
                fetched.insert_bytes(key.clone(), bytes.clone());
            }
            fetched.unpersisted.insert(key.clone());
        }
        fetched.unrecorded_receipts.extend(receipts.iter().cloned());
    }

    /// Take mandatory unpersisted local blobs, foreground fetched blobs, and receipts without
    /// draining best-effort [`PrefetchStaging`] (used by Web IndexedDB FIFO writes).
    pub fn begin_mandatory_blob_writes(&mut self) -> PendingBlobWriteBatch {
        let local_blobs = self.take_unpersisted_local_blobs();
        let fetched_blobs = self.take_unpersisted_fetched_blobs();
        let receipts = self.take_unrecorded_blob_receipts();
        for (key, _, _) in &local_blobs {
            *self
                .fetched_blobs
                .in_flight_local_blobs
                .entry(key.clone())
                .or_insert(0) += 1;
        }
        for (key, _) in &fetched_blobs {
            *self
                .fetched_blobs
                .in_flight_persists
                .entry(key.clone())
                .or_insert(0) += 1;
        }
        for (key, at) in &receipts {
            self.fetched_blobs
                .in_flight_receipts
                .entry(key.clone())
                .or_default()
                .push(*at);
        }
        PendingBlobWriteBatch {
            local_blobs,
            fetched_blobs,
            prefetch_blobs: Vec::new(),
            receipts,
        }
    }

    /// Take unpersisted local blobs, fetched blobs, and receipts while keeping them protected
    /// as in-flight until [`Self::confirm_blob_writes`] or [`Self::rollback_blob_writes`].
    pub fn begin_blob_writes(&mut self) -> PendingBlobWriteBatch {
        let mut batch = self.begin_mandatory_blob_writes();
        batch.prefetch_blobs = self.begin_prefetch_blob_persists();
        batch
    }

    /// Release in-flight protection after an async store (such as IndexedDB) commits `batch`.
    pub fn confirm_blob_writes(&mut self, batch: &PendingBlobWriteBatch) {
        for (key, _, bytes) in &batch.local_blobs {
            decrement_count(&mut self.fetched_blobs.in_flight_local_blobs, key);
            self.blob_prefetch.state.clear_tombstone(key);
            self.blob_prefetch
                .catalog
                .record_present(key.clone(), bytes.len() as u64);
        }
        for (key, bytes) in &batch.fetched_blobs {
            decrement_count(&mut self.fetched_blobs.in_flight_persists, key);
            self.blob_prefetch.state.clear_tombstone(key);
            self.blob_prefetch
                .catalog
                .record_present(key.clone(), bytes.len() as u64);
        }
        if !batch.local_blobs.is_empty() || !batch.fetched_blobs.is_empty() {
            self.blob_prefetch.bump_epoch();
        }
        self.blob_prefetch
            .staging
            .confirm_persists(&batch.prefetch_blobs, &mut self.blob_prefetch.catalog);
        for (key, at) in &batch.receipts {
            remove_in_flight_receipt(&mut self.fetched_blobs.in_flight_receipts, key, *at);
        }
        self.fetched_blobs.evict_to_budget(&self.blobs);
    }

    /// Requeue `batch` after an async store write fails so uploads and downloads are never lost.
    pub fn rollback_blob_writes(&mut self, batch: &PendingBlobWriteBatch) {
        for (key, _, _) in &batch.local_blobs {
            decrement_count(&mut self.fetched_blobs.in_flight_local_blobs, key);
            if self.blobs.contains_key(key) {
                self.unpersisted_blobs.insert(key.clone());
            }
        }
        for (key, _) in &batch.fetched_blobs {
            decrement_count(&mut self.fetched_blobs.in_flight_persists, key);
        }
        self.rollback_prefetch_blob_persists(&batch.prefetch_blobs);
        for (key, at) in &batch.receipts {
            remove_in_flight_receipt(&mut self.fetched_blobs.in_flight_receipts, key, *at);
        }
        self.requeue_blob_writes(&batch.fetched_blobs, &batch.receipts);
    }
}

fn decrement_count(map: &mut BTreeMap<String, usize>, key: &str) {
    if let Some(count) = map.get_mut(key) {
        *count = count.saturating_sub(1);
        if *count == 0 {
            map.remove(key);
        }
    }
}

fn remove_in_flight_receipt(map: &mut BTreeMap<String, Vec<i64>>, key: &str, at: i64) {
    if let Some(entries) = map.get_mut(key) {
        if let Some(pos) = entries.iter().position(|entry| *entry == at) {
            entries.remove(pos);
        }
        if entries.is_empty() {
            map.remove(key);
        }
    }
}

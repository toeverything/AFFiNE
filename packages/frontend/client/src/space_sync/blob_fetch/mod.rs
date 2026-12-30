//! The blobs of a cloud workspace by source.
//!
//! A session keeps the blobs that this device added (`WorkspaceSession::blobs`, each with its
//! upload state) apart from the blobs that it read from its local store or fetched from the
//! server ([`FetchedBlobs`]). Pure functions derive what the editors can show, what still goes
//! up, and what still comes down. Neither source ever overwrites the other.

mod persist;
mod session;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};

use crate::{
    blob_ingest::{BlobUploadState, IngestedBlobRecord},
    space_sync::blob_prewarm::LocalBlobBatchReader,
};

/// Default memory budget for fetched blobs on Native Desktop (128 MiB).
pub const DESKTOP_FETCHED_BLOB_BUDGET_BYTES: usize = 128 * 1024 * 1024;
/// Default memory budget for fetched blobs on Web Desktop (64 MiB).
pub const WEB_FETCHED_BLOB_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Default memory budget for fetched blobs on Mobile (32 MiB).
pub const MOBILE_FETCHED_BLOB_BUDGET_BYTES: usize = 32 * 1024 * 1024;

/// In-flight persistence batch for two-phase async stores (such as Web IndexedDB).
///
/// Keys remain protected from LRU eviction until [`WorkspaceSession::confirm_blob_writes`]
/// or [`WorkspaceSession::rollback_blob_writes`] settles the batch.
#[derive(Clone, Debug, Default)]
pub struct PendingBlobWriteBatch {
    pub local_blobs: Vec<(String, String, Arc<Vec<u8>>)>,
    pub fetched_blobs: Vec<(String, Arc<Vec<u8>>)>,
    pub prefetch_blobs: Vec<(String, Arc<Vec<u8>>)>,
    pub receipts: Vec<(String, i64)>,
}

impl PendingBlobWriteBatch {
    pub fn is_empty(&self) -> bool {
        self.local_blobs.is_empty()
            && self.fetched_blobs.is_empty()
            && self.prefetch_blobs.is_empty()
            && self.receipts.is_empty()
    }
}

fn default_fetched_blob_budget() -> usize {
    if cfg!(target_arch = "wasm32") {
        WEB_FETCHED_BLOB_BUDGET_BYTES
    } else {
        DESKTOP_FETCHED_BLOB_BUDGET_BYTES
    }
}

/// The blobs that a session read from its local store or fetched from the server.
pub struct FetchedBlobs {
    pub(crate) bytes: BTreeMap<String, Arc<Vec<u8>>>,
    /// Total bytes across `bytes`, maintained incrementally for LRU budget checks.
    total_bytes: usize,
    /// Memory byte budget for clean fetched entries in `bytes`.
    budget_bytes: usize,
    /// Monotonic logical access counter for deterministic LRU ordering.
    lru_clock: u64,
    /// Last access stamp per key in `bytes`.
    last_used: BTreeMap<String, u64>,
    /// Blobs from the server that no local store write holds yet.
    pub(crate) unpersisted: BTreeSet<String>,
    /// Fetched blobs currently in flight to an async local store (protected from LRU eviction).
    in_flight_persists: BTreeMap<String, usize>,
    /// Local upload blobs currently in flight to an async local store.
    in_flight_local_blobs: BTreeMap<String, usize>,
    /// Upload receipts, with their time, that no local store write records yet.
    pub(crate) unrecorded_receipts: BTreeMap<String, i64>,
    /// Upload receipts currently in flight to an async local store.
    in_flight_receipts: BTreeMap<String, Vec<i64>>,
    /// Changes with each new blob in `bytes`, eviction, or confirmed failure in `failed`.
    pub(crate) revision: u64,
    /// Blobs whose download failed repeatedly so editors can show the error state instead of loading.
    pub(crate) failed: BTreeSet<String>,
    /// The blob keys of each open document, at the document revision that they were read at.
    pub(in crate::space_sync) refs: BTreeMap<String, (u64, BTreeSet<String>)>,
    /// Currently displayed document IDs whose referenced keys are pinned against LRU eviction.
    pinned_docs: BTreeSet<String>,
    /// Currently focused foreground document ID for priority blob downloads.
    foreground_doc: Option<String>,
    /// Explicitly pinned blob keys (for example, visible document images/attachments).
    pinned_keys: BTreeSet<String>,
    /// Clean keys evicted by LRU that remain on disk and must not auto-requeue while unpinned.
    pub(crate) evicted_clean: BTreeSet<String>,
    /// Optional local batch reader attached by native hosts for first-frame prewarm.
    pub(in crate::space_sync) batch_reader: Option<Arc<dyn LocalBlobBatchReader>>,
}

impl std::fmt::Debug for FetchedBlobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchedBlobs")
            .field("count", &self.bytes.len())
            .field("total_bytes", &self.total_bytes)
            .field("budget_bytes", &self.budget_bytes)
            .field("unpersisted", &self.unpersisted.len())
            .field("in_flight_persists", &self.in_flight_persists.len())
            .field("unrecorded_receipts", &self.unrecorded_receipts.len())
            .field("in_flight_receipts", &self.in_flight_receipts.len())
            .field("revision", &self.revision)
            .field("failed", &self.failed.len())
            .finish()
    }
}

impl Default for FetchedBlobs {
    fn default() -> Self {
        Self {
            bytes: BTreeMap::new(),
            total_bytes: 0,
            budget_bytes: default_fetched_blob_budget(),
            lru_clock: 0,
            last_used: BTreeMap::new(),
            unpersisted: BTreeSet::new(),
            in_flight_persists: BTreeMap::new(),
            in_flight_local_blobs: BTreeMap::new(),
            unrecorded_receipts: BTreeMap::new(),
            in_flight_receipts: BTreeMap::new(),
            revision: 0,
            failed: BTreeSet::new(),
            refs: BTreeMap::new(),
            pinned_docs: BTreeSet::new(),
            foreground_doc: None,
            pinned_keys: BTreeSet::new(),
            evicted_clean: BTreeSet::new(),
            batch_reader: None,
        }
    }
}

impl FetchedBlobs {
    /// Drop the blob keys of a closed page. Another page session can repeat its revision.
    pub(crate) fn forget_doc_refs(&mut self, doc_id: &str) {
        self.refs.remove(doc_id);
    }

    pub(in crate::space_sync) fn touch(&mut self, key: &str) {
        if self.bytes.contains_key(key) {
            self.lru_clock = self.lru_clock.wrapping_add(1);
            self.last_used.insert(key.to_owned(), self.lru_clock);
        }
    }

    fn insert_bytes(&mut self, key: String, bytes: Arc<Vec<u8>>) {
        let new_len = bytes.len();
        self.evicted_clean.remove(&key);
        if let Some(old) = self.bytes.insert(key.clone(), bytes) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(new_len);
        self.lru_clock = self.lru_clock.wrapping_add(1);
        self.last_used.insert(key, self.lru_clock);
    }

    fn is_protected(
        &self,
        key: &str,
        local_blobs: &BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
    ) -> bool {
        if self.unpersisted.contains(key)
            || self.in_flight_persists.contains_key(key)
            || self.unrecorded_receipts.contains_key(key)
            || self.in_flight_receipts.contains_key(key)
            || local_blobs.contains_key(key)
            || self.pinned_keys.contains(key)
        {
            return true;
        }
        self.pinned_docs.iter().any(|doc_id| {
            self.refs
                .get(doc_id)
                .is_some_and(|(_, keys)| keys.contains(key))
        })
    }

    /// Evict clean, unpinned entries in LRU order until `total_bytes <= budget_bytes`.
    /// Never marks evicted keys as failed and never deletes from disk.
    fn evict_to_budget(
        &mut self,
        local_blobs: &BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
    ) -> Vec<String> {
        if self.total_bytes <= self.budget_bytes {
            return Vec::new();
        }
        let mut candidates: Vec<(u64, String)> = self
            .bytes
            .keys()
            .filter(|key| !self.is_protected(key, local_blobs))
            .map(|key| (self.last_used.get(key).copied().unwrap_or(0), key.clone()))
            .collect();
        crate::sort_slice(&mut candidates);
        let mut evicted = Vec::new();
        for (_, key) in candidates {
            if self.total_bytes <= self.budget_bytes {
                break;
            }
            if let Some(removed) = self.bytes.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
                self.last_used.remove(&key);
                self.evicted_clean.insert(key.clone());
                evicted.push(key);
            }
        }
        if !evicted.is_empty() {
            self.revision += 1;
        }
        evicted
    }
}

/// The media type of blob bytes that carry no type of their own: the common image and PDF
/// signatures, else `application/octet-stream`.
pub fn sniff_blob_mime(bytes: &[u8]) -> &'static str {
    const SIGNATURES: [(&[u8], &str); 6] = [
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (&[0xff, 0xd8, 0xff], "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"%PDF-", "application/pdf"),
        (b"BM", "image/bmp"),
    ];
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    SIGNATURES
        .iter()
        .find(|(magic, _)| bytes.starts_with(magic))
        .map_or("application/octet-stream", |(_, mime)| mime)
}

/// The blob keys that the images and attachments of `snapshot` refer to.
pub fn snapshot_blob_keys(snapshot: &PageSnapshot) -> BTreeSet<String> {
    snapshot
        .root
        .iter()
        .chain(&snapshot.detached)
        .flat_map(|node| node.walk())
        .filter_map(|block| match &block.content {
            BlockContent::Image { source_id, .. } | BlockContent::Attachment { source_id, .. }
                if !source_id.is_empty() =>
            {
                Some(source_id.clone())
            }
            _ => None,
        })
        .collect()
}

/// The blobs that this device added and the server has not confirmed, in key order.
pub fn blobs_to_upload(
    local: &BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
) -> Vec<String> {
    local
        .iter()
        .filter(|(_, (record, _))| record.upload_state != BlobUploadState::Uploaded)
        .map(|(key, _)| key.clone())
        .collect()
}

/// Each blob that a document refers to and that neither source holds, with the first document
/// (in ID order) that refers to it, which authorizes the read.
pub fn blobs_to_download(
    refs: &BTreeMap<String, (u64, BTreeSet<String>)>,
    local: &BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
    fetched: &BTreeMap<String, Arc<Vec<u8>>>,
) -> BTreeMap<String, String> {
    missing_from_refs(refs.iter(), local, fetched)
}

fn missing_from_refs<'a>(
    refs: impl Iterator<Item = (&'a String, &'a (u64, BTreeSet<String>))>,
    local: &BTreeMap<String, (IngestedBlobRecord, Arc<Vec<u8>>)>,
    fetched: &BTreeMap<String, Arc<Vec<u8>>>,
) -> BTreeMap<String, String> {
    let mut missing = BTreeMap::new();
    for (doc_id, (_, keys)) in refs {
        for key in keys {
            if !local.contains_key(key) && !fetched.contains_key(key) {
                missing.entry(key.clone()).or_insert_with(|| doc_id.clone());
            }
        }
    }
    missing
}

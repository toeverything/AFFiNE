//! The blobs of a cloud workspace by source.
//!
//! A session keeps the blobs that this device added (`WorkspaceSession::blobs`, each with its
//! upload state) apart from the blobs that it read from its local store or fetched from the
//! server ([`FetchedBlobs`]). Pure functions derive what the editors can show, what still goes
//! up, and what still comes down. Neither source ever overwrites the other.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_store::blob::matches_blob_sha256;
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    session::PageDocSession,
};

use super::blob_prewarm::LocalBlobBatchReader;
use crate::{
    ClientResult,
    blob_ingest::{BlobUploadState, IngestedBlobRecord, PickedMediaKind},
    session::WorkspaceSession,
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
    pub(super) refs: BTreeMap<String, (u64, BTreeSet<String>)>,
    /// Currently displayed document IDs whose referenced keys are pinned against LRU eviction.
    pinned_docs: BTreeSet<String>,
    /// Currently focused foreground document ID for priority blob downloads.
    foreground_doc: Option<String>,
    /// Explicitly pinned blob keys (for example, visible document images/attachments).
    pinned_keys: BTreeSet<String>,
    /// Clean keys evicted by LRU that remain on disk and must not auto-requeue while unpinned.
    pub(crate) evicted_clean: BTreeSet<String>,
    /// Optional local batch reader attached by native hosts for first-frame prewarm.
    pub(super) batch_reader: Option<Arc<dyn LocalBlobBatchReader>>,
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

    pub(super) fn touch(&mut self, key: &str) {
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
        candidates.sort();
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

impl WorkspaceSession {
    /// The bytes that the editors show for `key`: the blob of this device first, else the
    /// fetched one.
    pub fn displayable_blob(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.blob_shared_bytes(key)
            .or_else(|| self.fetched_blobs.bytes.get(key).cloned())
    }

    /// The bytes that this session holds for the visible document.
    pub fn displayable_doc_blobs(&mut self, doc_id: &str) -> Vec<(String, Arc<Vec<u8>>)> {
        self.refresh_blob_refs(Some(doc_id));
        let keys: Vec<String> = self
            .fetched_blobs
            .refs
            .get(doc_id)
            .map(|(_, keys)| keys.iter().cloned().collect())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(bytes) = self.blob_shared_bytes(&key) {
                out.push((key, bytes));
            } else if let Some(bytes) = self.fetched_blobs.bytes.get(&key).cloned() {
                self.fetched_blobs.touch(&key);
                out.push((key, bytes));
            }
        }
        out
    }

    /// Configure the memory byte budget for clean fetched blobs and evict excess entries.
    pub fn set_fetched_blob_budget(&mut self, budget_bytes: usize) -> Vec<String> {
        self.fetched_blobs.budget_bytes = budget_bytes;
        self.fetched_blobs.evict_to_budget(&self.blobs)
    }

    /// Current memory byte budget for fetched blobs.
    pub fn fetched_blob_budget(&self) -> usize {
        self.fetched_blobs.budget_bytes
    }

    /// Total bytes currently held in `FetchedBlobs`.
    pub fn fetched_blob_bytes(&self) -> usize {
        self.fetched_blobs.total_bytes
    }

    /// Pin the referenced blobs of `docs` so LRU eviction never removes displayed assets.
    pub fn set_pinned_blob_docs(&mut self, docs: impl IntoIterator<Item = String>) {
        let pinned: BTreeSet<String> = docs.into_iter().collect();
        for doc_id in &pinned {
            self.refresh_blob_refs(Some(doc_id));
        }
        self.fetched_blobs.pinned_docs = pinned;
        self.fetched_blobs.evict_to_budget(&self.blobs);
    }

    /// Currently pinned document IDs whose blobs stay resident in memory.
    pub fn pinned_blob_docs(&self) -> &BTreeSet<String> {
        &self.fetched_blobs.pinned_docs
    }

    /// Set the currently focused foreground document for priority blob scheduling.
    pub fn set_foreground_blob_doc(&mut self, doc_id: Option<String>) {
        self.fetched_blobs.foreground_doc = doc_id;
    }

    /// Currently focused foreground document for priority blob scheduling.
    pub fn foreground_blob_doc(&self) -> Option<&str> {
        self.fetched_blobs.foreground_doc.as_deref()
    }

    /// Whether `key` is a local upload source held in `session.blobs`.
    pub fn has_local_upload_blob(&self, key: &str) -> bool {
        self.blobs.contains_key(key)
    }

    /// Whether any currently open document still references `key`.
    pub(crate) fn is_blob_referenced(&self, key: &str) -> bool {
        self.fetched_blobs
            .refs
            .values()
            .any(|(_, keys)| keys.contains(key))
    }

    /// Known byte size of `key` from local upload records or open document attachment metadata.
    pub(crate) fn blob_known_size(&self, key: &str) -> Option<usize> {
        if let Some((_, bytes)) = self.blobs.get(key) {
            return Some(bytes.len());
        }
        for page in self.open_docs.values() {
            if let Ok(snapshot) = page.read_page_snapshot_arc() {
                for node in snapshot.root.iter().chain(&snapshot.detached) {
                    for block in node.walk() {
                        if let BlockContent::Attachment {
                            source_id, size, ..
                        } = &block.content
                            && source_id == key
                            && *size > 0
                            && let Ok(bytes) = usize::try_from(*size)
                        {
                            return Some(bytes);
                        }
                    }
                }
            }
        }
        None
    }

    /// Pin explicit blob keys (such as the active page's visible images/attachments).
    pub fn set_pinned_blob_keys(&mut self, keys: impl IntoIterator<Item = String>) {
        self.fetched_blobs.pinned_keys = keys.into_iter().collect();
        self.fetched_blobs.evict_to_budget(&self.blobs);
    }

    /// A number that changes whenever a fetched blob comes in or leaves the cache.
    pub fn fetched_blob_revision(&self) -> u64 {
        self.fetched_blobs.revision
    }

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

    /// The blobs that this session read from its store or fetched from the server.
    pub fn fetched_blobs(&self) -> impl Iterator<Item = (&str, &Arc<Vec<u8>>)> {
        self.fetched_blobs
            .bytes
            .iter()
            .map(|(key, bytes)| (key.as_str(), bytes))
    }

    /// The blobs whose download failed repeatedly and still have no bytes.
    pub fn failed_blobs(&self) -> &BTreeSet<String> {
        &self.fetched_blobs.failed
    }

    /// Record that downloading `key` failed repeatedly so editors can transition from loading to failed.
    pub fn mark_blob_fetch_failed(&mut self, key: &str) -> bool {
        if self.blobs.contains_key(key) || self.fetched_blobs.bytes.contains_key(key) {
            return false;
        }
        if self.fetched_blobs.failed.insert(key.to_owned()) {
            self.fetched_blobs.revision += 1;
            return true;
        }
        false
    }

    /// Queue a blob that an editor added for upload, unless the session already has it from
    /// either source. Return whether it queued the blob.
    pub fn queue_editor_blob(
        &mut self,
        key: &str,
        bytes: Arc<Vec<u8>>,
        mime_type: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        if self.blobs.contains_key(key) || self.fetched_blobs.bytes.contains_key(key) {
            return Ok(false);
        }
        self.queue_shared_blob_upload(key, bytes, mime_type, now_ms)?;
        if self.fetched_blobs.failed.remove(key) {
            self.fetched_blobs.revision += 1;
        }
        Ok(true)
    }

    /// Take back a blob that the local store holds and the server has not confirmed. The store
    /// holds it already, so no flush writes it again. Bytes that do not match the key stay out.
    pub fn restore_pending_upload(
        &mut self,
        key: &str,
        mime_type: &str,
        bytes: Vec<u8>,
        now_ms: i64,
    ) -> bool {
        if bytes.is_empty() || !matches_blob_sha256(key, &bytes) || self.blobs.contains_key(key) {
            return false;
        }
        let kind = if mime_type.starts_with("image/") && mime_type != "image/svg+xml" {
            PickedMediaKind::Image
        } else {
            PickedMediaKind::Attachment
        };
        let record = IngestedBlobRecord {
            key: key.to_owned(),
            filename: key.to_owned(),
            mime_type: mime_type.to_owned(),
            byte_size: bytes.len(),
            dimensions: None,
            kind,
            upload_state: BlobUploadState::Queued,
            created_at_ms: now_ms,
        };
        self.blobs.insert(key.to_owned(), (record, Arc::new(bytes)));
        true
    }

    /// Keep a blob that the local store or the server gave. `from_server` marks it for the next
    /// local store write. Bytes that do not match the key stay out.
    pub fn store_fetched_blob(&mut self, key: &str, bytes: Vec<u8>, from_server: bool) -> bool {
        if bytes.is_empty() || !matches_blob_sha256(key, &bytes) {
            return false;
        }
        self.fetched_blobs.failed.remove(key);
        self.blob_prefetch.state.clear_tombstone(key);
        self.fetched_blobs
            .insert_bytes(key.to_owned(), Arc::new(bytes));
        if from_server {
            self.fetched_blobs.unpersisted.insert(key.to_owned());
        }
        self.fetched_blobs.revision += 1;
        self.fetched_blobs.evict_to_budget(&self.blobs);
        true
    }

    /// Record a receipt of the server for an upload of this device.
    pub(crate) fn record_blob_receipt(&mut self, key: &str, now_ms: i64) {
        if self.mark_blob_uploaded(key) {
            self.fetched_blobs
                .unrecorded_receipts
                .insert(key.to_owned(), now_ms);
        }
    }

    /// Read the blob keys of each open document whose revision changed, and drop the keys of
    /// the documents that closed.
    fn refresh_blob_refs(&mut self, visible: Option<&str>) {
        let refs = &mut self.fetched_blobs.refs;
        refs.retain(|doc_id, _| self.open_docs.contains_key(doc_id));
        let mut updated_images: Vec<(String, Vec<String>)> = Vec::new();
        let mut refresh = |doc_id: &String, page: &PageDocSession| {
            let revision = page.revision();
            if refs.get(doc_id).is_some_and(|(seen, _)| *seen == revision) {
                return;
            }
            let (keys, image_keys) = page
                .read_page_snapshot_arc()
                .map(|snapshot| {
                    (
                        snapshot_blob_keys(&snapshot),
                        super::blob_prefetch::snapshot_image_blob_keys(&snapshot),
                    )
                })
                .unwrap_or_default();
            refs.insert(doc_id.clone(), (revision, keys));
            updated_images.push((doc_id.clone(), image_keys));
        };
        if let Some(id) = visible {
            if let Some((id, page)) = self.open_docs.get_key_value(id) {
                refresh(id, page);
            }
        } else {
            for (id, page) in &self.open_docs {
                refresh(id, page);
            }
        }
        if !updated_images.is_empty() {
            for (doc_id, image_keys) in updated_images {
                self.blob_prefetch.refs.set_doc_refs(&doc_id, image_keys);
            }
            self.blob_prefetch.bump_epoch();
        }
    }

    /// Each blob that an open document refers to and that neither source holds, with the
    /// document that authorizes its read.
    ///
    /// Clean keys evicted by LRU stay out of background scans (`visible == None`) unless pinned,
    /// preventing idle re-read loops. Explicit visible demands (`visible == Some(doc)`) or pinned
    /// keys re-read from local disk on demand.
    pub fn missing_blobs(&mut self, visible: Option<&str>) -> BTreeMap<String, String> {
        self.refresh_blob_refs(visible);
        // Promote any staged prefetch hits into FetchedBlobs immediately so opening a doc while
        // its prefetched image is still persisting triggers zero duplicate HTTP downloads.
        let staged_hits: Vec<String> = {
            let refs = &self.fetched_blobs.refs;
            let iter: Box<dyn Iterator<Item = &BTreeSet<String>>> = match visible {
                Some(id) => Box::new(refs.get(id).map(|(_, ks)| ks).into_iter()),
                None => Box::new(refs.values().map(|(_, ks)| ks)),
            };
            iter.flatten()
                .filter(|key| {
                    !self.blobs.contains_key(*key)
                        && !self.fetched_blobs.bytes.contains_key(*key)
                        && self.blob_prefetch.staging.contains_key(key)
                })
                .cloned()
                .collect()
        };
        for key in staged_hits {
            let _ = self.promote_staged_prefetch_to_fetched(&key);
        }
        let refs = &self.fetched_blobs.refs;
        let local = &self.blobs;
        let fetched = &self.fetched_blobs.bytes;
        match visible {
            Some(id) => missing_from_refs(refs.get_key_value(id).into_iter(), local, fetched),
            None => {
                let mut missing = blobs_to_download(refs, local, fetched);
                if !self.fetched_blobs.evicted_clean.is_empty() {
                    let evicted = &self.fetched_blobs.evicted_clean;
                    let pinned_keys = &self.fetched_blobs.pinned_keys;
                    let pinned_docs = &self.fetched_blobs.pinned_docs;
                    missing.retain(|key, _| {
                        !evicted.contains(key)
                            || pinned_keys.contains(key)
                            || pinned_docs
                                .iter()
                                .any(|doc| refs.get(doc).is_some_and(|(_, ks)| ks.contains(key)))
                    });
                }
                missing
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        blob_ingest::{PickedMediaInput, prepare_ingested_blob},
        space_sync::blob_prewarm::{
            BlobPrewarmBudget, LocalBlobBatchOutcome, LocalBlobBatchReader,
        },
    };

    fn record(key: &str, state: BlobUploadState) -> (IngestedBlobRecord, Arc<Vec<u8>>) {
        let input = PickedMediaInput {
            filename: "a.bin".into(),
            mime_type: "application/octet-stream".into(),
            bytes: key.as_bytes().to_vec(),
            dimensions: None,
            caption: String::new(),
        };
        let mut record = prepare_ingested_blob(&input, 0).unwrap();
        record.key = key.into();
        record.upload_state = state;
        (record, Arc::new(key.as_bytes().to_vec()))
    }

    #[test]
    fn the_two_sources_derive_uploads_and_downloads_without_overwriting_each_other() {
        let local: BTreeMap<_, _> = [
            ("mine-queued", BlobUploadState::Queued),
            ("mine-failed", BlobUploadState::Failed),
            ("mine-done", BlobUploadState::Uploaded),
        ]
        .into_iter()
        .map(|(key, state)| (key.to_owned(), record(key, state)))
        .collect();
        let fetched: BTreeMap<_, _> = [("theirs".to_owned(), Arc::new(vec![1]))].into();
        let refs: BTreeMap<_, _> = [
            (
                "doc-b".to_owned(),
                (
                    1,
                    ["missing", "mine-done", "theirs"].map(String::from).into(),
                ),
            ),
            (
                "doc-a".to_owned(),
                (1, ["missing", "other"].map(String::from).into()),
            ),
        ]
        .into();
        assert_eq!(blobs_to_upload(&local), ["mine-failed", "mine-queued"]);
        assert_eq!(
            blobs_to_download(&refs, &local, &fetched),
            BTreeMap::from([
                ("missing".to_owned(), "doc-a".to_owned()),
                ("other".to_owned(), "doc-a".to_owned()),
            ])
        );
    }

    #[test]
    fn lru_evicts_only_clean_unpinned_entries_bumps_revision_and_never_marks_failed() {
        use affine_store::blob::compute_blob_key;

        use crate::{HostKind, test_ports::RecordingPeer};

        let peer = RecordingPeer::default();
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        session.bind_document_peer(Box::new(peer.handle())).unwrap();

        let make = |tag: u8, len: usize| {
            let bytes = vec![tag; len];
            let key = compute_blob_key(&bytes);
            (key, bytes)
        };
        let (clean_old, bytes_old) = make(1, 64);
        let (clean_new, bytes_new) = make(2, 64);
        let (pinned, bytes_pinned) = make(3, 64);
        let (unpersisted, bytes_unpersisted) = make(4, 64);
        let (upload_src, bytes_upload) = make(5, 64);

        session.set_fetched_blob_budget(1024);
        assert!(session.store_fetched_blob(&clean_old, bytes_old, false));
        assert!(session.store_fetched_blob(&clean_new, bytes_new, false));
        assert!(session.store_fetched_blob(&pinned, bytes_pinned, false));
        assert!(session.store_fetched_blob(&unpersisted, bytes_unpersisted, true));
        session
            .queue_editor_blob(
                &upload_src,
                Arc::new(bytes_upload),
                "application/octet-stream",
                10,
            )
            .unwrap();
        session.set_pinned_blob_keys([pinned.clone()]);

        // Budget of 192 bytes: pinned (64) + unpersisted (64) + clean_new (64) = 192;
        // clean_old must be evicted first, protected entries stay untouched.
        let rev_before = session.fetched_blob_revision();
        let evicted = session.set_fetched_blob_budget(192);
        assert_eq!(evicted, vec![clean_old.clone()]);
        assert!(session.fetched_blob_revision() > rev_before);
        assert!(session.displayable_blob(&clean_old).is_none());
        assert!(session.displayable_blob(&clean_new).is_some());
        assert!(session.displayable_blob(&pinned).is_some());
        assert!(session.displayable_blob(&unpersisted).is_some());
        assert!(session.displayable_blob(&upload_src).is_some());
        assert!(!session.failed_blobs().contains(&clean_old));
    }

    #[test]
    fn web_two_phase_blob_writes_protect_in_flight_and_recover_on_idb_failure() {
        use affine_store::blob::compute_blob_key;

        use crate::{HostKind, test_ports::RecordingPeer};

        let peer = RecordingPeer::default();
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Web,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        session.bind_document_peer(Box::new(peer.handle())).unwrap();
        session.set_fetched_blob_budget(64);

        let local_bytes = vec![7u8; 48];
        let local_key = compute_blob_key(&local_bytes);
        session
            .queue_editor_blob(&local_key, Arc::new(local_bytes), "image/png", 1)
            .unwrap();
        session.record_blob_receipt(&local_key, 2);

        let fetched_bytes = vec![9u8; 80];
        let fetched_key = compute_blob_key(&fetched_bytes);
        assert!(session.store_fetched_blob(&fetched_key, fetched_bytes, true));

        let batch = session.begin_blob_writes();
        assert_eq!(batch.local_blobs.len(), 1);
        assert_eq!(batch.fetched_blobs.len(), 1);
        assert_eq!(batch.receipts.len(), 1);
        // Still protected while IDB commit is in flight, even over the 64-byte LRU budget.
        assert!(session.has_pending_blob_writes());
        assert!(session.set_fetched_blob_budget(32).is_empty());
        assert!(session.displayable_blob(&fetched_key).is_some());

        // Simulate IDB failure: rollback requeues every item cleanly for retry.
        session.rollback_blob_writes(&batch);
        assert!(session.has_pending_blob_writes());
        let retry = session.begin_blob_writes();
        assert_eq!(retry.local_blobs.len(), 1);
        assert_eq!(retry.fetched_blobs.len(), 1);
        assert_eq!(retry.receipts.len(), 1);

        // Simulate IDB commit success: protection clears and LRU can now evict.
        session.confirm_blob_writes(&retry);
        assert!(!session.has_pending_blob_writes());
        assert!(session.displayable_blob(&fetched_key).is_none());
        assert!(!session.failed_blobs().contains(&fetched_key));
    }

    #[test]
    fn prewarm_local_blobs_dedups_by_scope_and_enforces_byte_and_timeout_guardrails() {
        use affine_store::blob::compute_blob_key;

        use crate::{HostKind, test_ports::RecordingPeer};

        struct FakeBatchReader {
            store: BTreeMap<String, Vec<u8>>,
            timed_out: bool,
            calls: std::sync::atomic::AtomicUsize,
        }

        impl LocalBlobBatchReader for FakeBatchReader {
            fn read_blobs_batch(
                &self,
                keys: &[String],
                _budget: &BlobPrewarmBudget,
            ) -> LocalBlobBatchOutcome {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if self.timed_out {
                    return LocalBlobBatchOutcome {
                        blobs: BTreeMap::new(),
                        timed_out: true,
                    };
                }
                let blobs = keys
                    .iter()
                    .filter_map(|k| self.store.get(k).map(|v| (k.clone(), v.clone())))
                    .collect();
                LocalBlobBatchOutcome {
                    blobs,
                    timed_out: false,
                }
            }
        }

        let peer = RecordingPeer::default();
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        session.bind_document_peer(Box::new(peer.handle())).unwrap();

        let small_a = vec![1u8; 32];
        let small_b = vec![2u8; 32];
        let large = vec![3u8; 128];
        let key_a = compute_blob_key(&small_a);
        let key_b = compute_blob_key(&small_b);
        let key_large = compute_blob_key(&large);
        let reader = Arc::new(FakeBatchReader {
            store: BTreeMap::from([
                (key_a.clone(), small_a.clone()),
                (key_b.clone(), small_b.clone()),
                (key_large.clone(), large.clone()),
            ]),
            timed_out: false,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        session.set_local_blob_batch_reader(reader.clone());

        // Wrong workspace returns nothing and performs 0 reads.
        let wrong_ws = session.prewarm_local_blobs_for_workspace(
            "ws-other",
            std::slice::from_ref(&key_a),
            &BlobPrewarmBudget::default(),
        );
        assert!(wrong_ws.loaded.is_empty());
        assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Tight budget loads small_a (32B), defers small_b (total>48B) and large (>64B), in 1 batch call.
        let budget = BlobPrewarmBudget {
            max_total_bytes: 48,
            max_single_blob_bytes: 64,
            max_items: 8,
            max_elapsed_ms: 16,
        };
        let keys = vec![
            key_a.clone(),
            key_a.clone(),
            key_large.clone(),
            key_b.clone(),
        ];
        let res = session.prewarm_local_blobs_for_workspace("ws-1", &keys, &budget);
        assert!(!res.timed_out);
        assert_eq!(reader.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(res.loaded.contains_key(&key_a));
        assert!(!res.loaded.contains_key(&key_large));
        assert!(res.deferred.contains(&key_large));
        assert!(res.deferred.contains(&key_b));

        // Timed-out reader returns immediately without blocking and defers missing keys.
        let slow_reader = Arc::new(FakeBatchReader {
            store: BTreeMap::new(),
            timed_out: true,
            calls: std::sync::atomic::AtomicUsize::new(0),
        });
        session.set_local_blob_batch_reader(slow_reader);
        let slow = session.prewarm_local_blobs_for_workspace(
            "ws-1",
            std::slice::from_ref(&key_b),
            &budget,
        );
        assert!(slow.timed_out);
        assert!(slow.loaded.is_empty());
        assert_eq!(slow.deferred, vec![key_b]);
    }
}

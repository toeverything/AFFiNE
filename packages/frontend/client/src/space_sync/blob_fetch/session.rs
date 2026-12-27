//! Session-facing blob lookup, pinning, ref scanning, and ingestion helpers.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use affine_store::blob::matches_blob_sha256;
use blocksuite_playground_doc::{read::BlockContent, session::PageDocSession};

use crate::{
    ClientResult,
    blob_ingest::{BlobUploadState, IngestedBlobRecord, PickedMediaKind},
    session::WorkspaceSession,
    space_sync::blob_prefetch::snapshot_image_blob_keys,
};

use super::{blobs_to_download, missing_from_refs, snapshot_blob_keys};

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
                        snapshot_image_blob_keys(&snapshot),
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
}

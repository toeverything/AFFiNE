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

use crate::{
    ClientResult,
    blob_ingest::{BlobUploadState, IngestedBlobRecord, PickedMediaKind},
    session::WorkspaceSession,
};

/// The blobs that a session read from its local store or fetched from the server.
#[derive(Debug, Default)]
pub struct FetchedBlobs {
    pub(crate) bytes: BTreeMap<String, Arc<Vec<u8>>>,
    /// Blobs from the server that no local store write holds yet.
    pub(crate) unpersisted: BTreeSet<String>,
    /// Upload receipts, with their time, that no local store write records yet.
    pub(crate) unrecorded_receipts: BTreeMap<String, i64>,
    /// Changes with each new blob in `bytes` or confirmed failure in `failed`, so a reader copies only when it changed.
    pub(crate) revision: u64,
    /// Blobs whose download failed repeatedly so editors can show the error state instead of loading.
    pub(crate) failed: BTreeSet<String>,
    /// The blob keys of each open document, at the document revision that they were read at.
    refs: BTreeMap<String, (u64, BTreeSet<String>)>,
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
        self.fetched_blobs
            .refs
            .get(doc_id)
            .into_iter()
            .flat_map(|(_, keys)| keys)
            .filter_map(|key| self.displayable_blob(key).map(|bytes| (key.clone(), bytes)))
            .collect()
    }

    /// A number that changes whenever a fetched blob comes in.
    pub fn fetched_blob_revision(&self) -> u64 {
        self.fetched_blobs.revision
    }

    /// Whether a cloud blob or its upload receipt still needs a store write.
    pub fn has_pending_blob_writes(&self) -> bool {
        !self.fetched_blobs.unpersisted.is_empty()
            || !self.fetched_blobs.unrecorded_receipts.is_empty()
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
        let fetched = &mut self.fetched_blobs;
        fetched.failed.remove(key);
        fetched.bytes.insert(key.to_owned(), Arc::new(bytes));
        if from_server {
            fetched.unpersisted.insert(key.to_owned());
        }
        fetched.revision += 1;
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
        let mut refresh = |doc_id: &String, page: &PageDocSession| {
            let revision = page.revision();
            if refs.get(doc_id).is_some_and(|(seen, _)| *seen == revision) {
                return;
            }
            let keys = page
                .read_page_snapshot_arc()
                .map(|snapshot| snapshot_blob_keys(&snapshot))
                .unwrap_or_default();
            refs.insert(doc_id.clone(), (revision, keys));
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
    }

    /// Each blob that an open document refers to and that neither source holds, with the
    /// document that authorizes its read.
    pub(crate) fn missing_blobs(&mut self, visible: Option<&str>) -> BTreeMap<String, String> {
        self.refresh_blob_refs(visible);
        let refs = &self.fetched_blobs.refs;
        let local = &self.blobs;
        let fetched = &self.fetched_blobs.bytes;
        match visible {
            Some(id) => missing_from_refs(refs.get_key_value(id).into_iter(), local, fetched),
            None => blobs_to_download(refs, local, fetched),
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
        fetched
            .unpersisted
            .extend(blobs.iter().map(|(key, _)| key.clone()));
        fetched.unrecorded_receipts.extend(receipts.iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob_ingest::{PickedMediaInput, prepare_ingested_blob};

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
}

//! Physically isolated local composer draft store (`ComposerDraftStore`).
//!
//! Keeps unpublished drafts and their content-addressed SHA-256 attachments
//! strictly outside collaborative `<spaceId>.db` workspace databases, with
//! reference-counted garbage collection and one-way idempotent importers for
//! legacy Web Desktop and Electron dual-source directories.

use std::collections::{BTreeMap, BTreeSet};

use affine_store::blob::compute_sha256_hex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`ComposerDraftStore`].
#[derive(Debug, Error, Eq, PartialEq)]
pub enum DraftStoreError {
    #[error("draft store path `{0}` collides with a collaborative workspace database")]
    WorkspaceDbCollision(String),

    #[error("draft `{0}` not found")]
    DraftNotFound(String),

    #[error("attachment `{0}` not found")]
    AttachmentNotFound(String),

    #[error("invalid content hash `{0}` (expected 64 lowercase hex characters)")]
    InvalidContentHash(String),

    #[error("storage backend error: {0}")]
    Backend(String),
}

pub type DraftStoreResult<T> = Result<T, DraftStoreError>;

/// Content-addressed SHA-256 digest (strictly 64 lowercase hex characters).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
pub struct ContentHash(String);

impl ContentHash {
    /// Validate and construct a `ContentHash` from a 64-char lowercase hex string.
    pub fn parse(raw: impl Into<String>) -> DraftStoreResult<Self> {
        let s = raw.into();
        if Self::is_valid_hex(&s) {
            Ok(Self(s))
        } else {
            Err(DraftStoreError::InvalidContentHash(s))
        }
    }

    pub fn is_valid_hex(s: &str) -> bool {
        s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    /// Compute the SHA-256 content hash of `bytes`.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self(compute_sha256_hex(bytes))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// Metadata for a content-addressed draft attachment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentMeta {
    pub hash: ContentHash,
    pub mime_type: String,
    pub filename: String,
    pub byte_len: usize,
    pub ref_count: usize,
}

/// One unpublished local composer draft.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraft {
    pub draft_id: String,
    pub workspace_id: String,
    pub target_doc_id: Option<String>,
    pub title: String,
    pub body_markdown: String,
    pub attachment_hashes: Vec<ContentHash>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Optional origin fingerprint recorded for one-way idempotent migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_from: Option<String>,
}

/// Persisted snapshot written to the isolated local draft namespace.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftStoreSnapshot {
    pub namespace: String,
    pub drafts: BTreeMap<String, ComposerDraft>,
    pub attachments: BTreeMap<ContentHash, AttachmentMeta>,
    pub imported_sources: BTreeSet<String>,
}

/// Keyed change set that [`DraftStorageBackend::commit`] persists atomically.
///
/// A `None` value removes the draft or attachment record. Every entry holds an absolute value,
/// so a replay of a delta that a snapshot already contains does not change the snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftStoreDelta {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub drafts: BTreeMap<String, Option<ComposerDraft>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attachments: BTreeMap<ContentHash, Option<AttachmentMeta>>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub imported_sources: BTreeSet<String>,
}

impl DraftStoreDelta {
    pub fn is_empty(&self) -> bool {
        self.drafts.is_empty() && self.attachments.is_empty() && self.imported_sources.is_empty()
    }

    /// Applies every entry of the delta to `snapshot`.
    pub fn apply_to(&self, snapshot: &mut DraftStoreSnapshot) {
        for (draft_id, draft) in &self.drafts {
            match draft {
                Some(draft) => snapshot.drafts.insert(draft_id.clone(), draft.clone()),
                None => snapshot.drafts.remove(draft_id),
            };
        }
        for (hash, meta) in &self.attachments {
            match meta {
                Some(meta) => snapshot.attachments.insert(hash.clone(), meta.clone()),
                None => snapshot.attachments.remove(hash),
            };
        }
        snapshot
            .imported_sources
            .extend(self.imported_sources.iter().cloned());
    }

    /// Returns the staged attachment record for `hash`, seeded from `base` on first access.
    fn attachment_mut(
        &mut self,
        base: &DraftStoreSnapshot,
        hash: &ContentHash,
    ) -> &mut Option<AttachmentMeta> {
        self.attachments
            .entry(hash.clone())
            .or_insert_with(|| base.attachments.get(hash).cloned())
    }
}

/// Pluggable persistence backend for [`ComposerDraftStore`].
pub trait DraftStorageBackend {
    /// Physical namespace identifier (e.g. `local://composer-drafts` or filesystem path).
    fn namespace(&self) -> &str;

    /// Load the latest persisted metadata snapshot.
    fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>>;

    /// Persist `delta` atomically. Return the latest full state if the backend reloads it.
    fn commit(&mut self, delta: &DraftStoreDelta) -> DraftStoreResult<Option<DraftStoreSnapshot>>;

    /// Store raw attachment bytes under their SHA-256 content hash.
    fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()>;

    /// Read raw attachment bytes by SHA-256 content hash.
    fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>>;

    /// Remove an unreferenced attachment blob.
    fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool>;
}

mod backends;
#[cfg(all(test, not(target_family = "wasm")))]
mod disk_tests;
mod importers;
#[cfg(test)]
mod tests;

#[cfg(not(target_family = "wasm"))]
pub use backends::DiskDraftBackend;
pub use backends::{
    DesktopDraftBackend, LocalDraftBackend, MemoryDraftBackend, validate_isolated_namespace,
    validate_workspace_segment,
};
pub use importers::{
    DraftImportReport, DraftImportSource, ElectronDualSourceDraftImporter, LegacyDraftAttachment,
    LegacyDraftRecord, WebDesktopLegacyDraftImporter,
};

/// Physically isolated local draft store with SHA-256 attachment deduplication and refcount GC.
pub struct ComposerDraftStore<B: DraftStorageBackend = MemoryDraftBackend> {
    backend: B,
    state: DraftStoreSnapshot,
}

impl ComposerDraftStore<MemoryDraftBackend> {
    /// Create an isolated in-memory draft store.
    pub fn in_memory(namespace: impl Into<String>) -> DraftStoreResult<Self> {
        let backend = MemoryDraftBackend::new(namespace)?;
        Self::open(backend)
    }
}

impl<B: DraftStorageBackend> ComposerDraftStore<B> {
    /// Open a draft store over `backend`, verifying physical isolation from `<spaceId>.db`.
    pub fn open(backend: B) -> DraftStoreResult<Self> {
        validate_isolated_namespace(backend.namespace())?;
        let state = backend
            .load_snapshot()?
            .unwrap_or_else(|| DraftStoreSnapshot {
                namespace: backend.namespace().to_string(),
                ..DraftStoreSnapshot::default()
            });
        Ok(Self { backend, state })
    }

    /// Construct a draft store over a fresh (empty) backend without loading an
    /// existing snapshot (used for isolated in-memory or unavailable fallback backends).
    pub fn from_fresh_backend(backend: B) -> Self {
        let namespace = backend.namespace().to_string();
        Self {
            backend,
            state: DraftStoreSnapshot {
                namespace,
                ..DraftStoreSnapshot::default()
            },
        }
    }

    pub fn namespace(&self) -> &str {
        self.backend.namespace()
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn draft_count(&self) -> usize {
        self.state.drafts.len()
    }

    pub fn attachment_count(&self) -> usize {
        self.state.attachments.len()
    }

    pub fn list_drafts(&self) -> Vec<&ComposerDraft> {
        let mut list: Vec<&ComposerDraft> = self.state.drafts.values().collect();
        crate::sort_slice_by(&mut list, |a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.draft_id.cmp(&b.draft_id))
        });
        list
    }

    pub fn get_draft(&self, draft_id: &str) -> Option<&ComposerDraft> {
        self.state.drafts.get(draft_id)
    }

    pub fn attachment_meta(&self, hash: &ContentHash) -> Option<&AttachmentMeta> {
        self.state.attachments.get(hash)
    }

    pub fn read_attachment(&self, hash: &ContentHash) -> DraftStoreResult<Vec<u8>> {
        self.backend
            .get_blob(hash)?
            .ok_or_else(|| DraftStoreError::AttachmentNotFound(hash.as_str().to_string()))
    }

    /// Update the in-memory state after the backend accepts the change.
    fn commit(&mut self, delta: DraftStoreDelta) -> DraftStoreResult<()> {
        if !delta.is_empty() {
            match self.backend.commit(&delta)? {
                Some(snapshot) => self.state = snapshot,
                None => delta.apply_to(&mut self.state),
            }
        }
        Ok(())
    }

    /// Create or update a local draft (preserving existing attachment references).
    pub fn upsert_draft(
        &mut self,
        draft_id: impl Into<String>,
        workspace_id: impl Into<String>,
        target_doc_id: Option<String>,
        title: impl Into<String>,
        body_markdown: impl Into<String>,
        now_ms: i64,
    ) -> DraftStoreResult<ComposerDraft> {
        let draft_id = draft_id.into();
        let (attachment_hashes, created_at_ms, imported_from) =
            match self.state.drafts.get(&draft_id) {
                Some(existing) => (
                    existing.attachment_hashes.clone(),
                    existing.created_at_ms,
                    existing.imported_from.clone(),
                ),
                None => (Vec::new(), now_ms, None),
            };
        let draft = ComposerDraft {
            draft_id: draft_id.clone(),
            workspace_id: workspace_id.into(),
            target_doc_id,
            title: title.into(),
            body_markdown: body_markdown.into(),
            attachment_hashes,
            created_at_ms,
            updated_at_ms: now_ms,
            imported_from,
        };
        let mut delta = DraftStoreDelta::default();
        delta.drafts.insert(draft_id, Some(draft.clone()));
        self.commit(delta)?;
        Ok(draft)
    }

    /// Attach bytes to a draft using SHA-256 content addressing and deduplication.
    ///
    /// Returns `(hash, was_deduplicated)`.
    pub fn attach_bytes(
        &mut self,
        draft_id: &str,
        filename: impl Into<String>,
        mime_type: impl Into<String>,
        bytes: &[u8],
        now_ms: i64,
    ) -> DraftStoreResult<(ContentHash, bool)> {
        let Some(draft) = self.state.drafts.get(draft_id) else {
            return Err(DraftStoreError::DraftNotFound(draft_id.to_string()));
        };
        let hash = ContentHash::of_bytes(bytes);
        let attached_draft = (!draft.attachment_hashes.contains(&hash)).then(|| {
            let mut draft = draft.clone();
            draft.attachment_hashes.push(hash.clone());
            draft.updated_at_ms = now_ms;
            draft
        });

        let blob_present = self.backend.get_blob(&hash)?.is_some();
        let had_live_meta = self
            .state
            .attachments
            .get(&hash)
            .is_some_and(|m| m.ref_count > 0);
        let was_deduplicated = had_live_meta && blob_present;
        if !blob_present {
            self.backend.put_blob(&hash, bytes)?;
        }

        let mut delta = DraftStoreDelta::default();
        let mut meta = self
            .state
            .attachments
            .get(&hash)
            .cloned()
            .unwrap_or_else(|| AttachmentMeta {
                hash: hash.clone(),
                mime_type: String::new(),
                filename: String::new(),
                byte_len: 0,
                ref_count: 0,
            });
        if meta.ref_count == 0 {
            meta.mime_type = mime_type.into();
            meta.filename = filename.into();
            meta.byte_len = bytes.len();
        }
        if let Some(draft) = attached_draft {
            meta.ref_count += 1;
            delta.drafts.insert(draft_id.to_string(), Some(draft));
        }
        delta.attachments.insert(hash.clone(), Some(meta));

        if let Err(err) = self.commit(delta) {
            if !blob_present && !had_live_meta {
                let _ = self.backend.delete_blob(&hash);
            }
            return Err(err);
        }
        Ok((hash, was_deduplicated))
    }

    /// Delete a draft, persist the change first, and then GC unreferenced blobs.
    ///
    /// Committing the metadata before deleting unreferenced blobs ensures that if the commit
    /// fails, both `self.state` and all attachment blobs remain untouched so no persisted draft
    /// can ever be left with dangling attachment hashes.
    ///
    /// Returns the number of unreferenced attachment blobs reclaimed.
    pub fn delete_draft(&mut self, draft_id: &str) -> DraftStoreResult<usize> {
        let Some(removed) = self.state.drafts.get(draft_id) else {
            return Err(DraftStoreError::DraftNotFound(draft_id.to_string()));
        };
        let mut delta = DraftStoreDelta::default();
        for hash in &removed.attachment_hashes {
            if let Some(meta) = delta.attachment_mut(&self.state, hash) {
                meta.ref_count = meta.ref_count.saturating_sub(1);
            }
        }
        delta.attachments.retain(|_, meta| meta.is_some());
        delta.drafts.insert(draft_id.to_string(), None);
        self.commit(delta)?;
        self.gc_unreferenced_attachments()
    }

    /// Reclaim all attachments with `ref_count == 0` from both metadata and blob storage.
    pub fn gc_unreferenced_attachments(&mut self) -> DraftStoreResult<usize> {
        let dead: Vec<ContentHash> = self
            .state
            .attachments
            .iter()
            .filter(|(_, meta)| meta.ref_count == 0)
            .map(|(h, _)| h.clone())
            .collect();
        let mut reclaimed = 0usize;
        let mut delta = DraftStoreDelta::default();
        for hash in dead {
            if self.backend.delete_blob(&hash)? {
                reclaimed += 1;
            }
            delta.attachments.insert(hash, None);
        }
        self.commit(delta)?;
        Ok(reclaimed)
    }

    /// Run a one-way idempotent import from `source`.
    ///
    /// Re-running the same source skips already-imported records without duplicating drafts
    /// or inflating attachment reference counts. Candidate drafts, attachment reference counts,
    /// and import fingerprints are staged in one delta and published to `self.state` only after
    /// the backend commits it.
    pub fn import_one_way(
        &mut self,
        source: &dyn DraftImportSource,
    ) -> DraftStoreResult<DraftImportReport> {
        let origin = source.origin_id().to_string();
        let records = source.collect_drafts()?;
        let mut report = DraftImportReport::default();
        let mut newly_written_blobs: Vec<ContentHash> = Vec::new();

        let staged: DraftStoreResult<DraftStoreDelta> = (|| {
            let mut delta = DraftStoreDelta::default();
            for rec in records {
                let fingerprint = format!("{origin}::{}", rec.source_key);
                if self.state.imported_sources.contains(&fingerprint)
                    || delta.imported_sources.contains(&fingerprint)
                {
                    report.skipped_already_imported += 1;
                    continue;
                }

                let draft_id = format!("import-{}-{}", origin.replace(':', "-"), rec.source_key);
                let mut draft = ComposerDraft {
                    draft_id: draft_id.clone(),
                    workspace_id: rec.workspace_id,
                    target_doc_id: rec.target_doc_id,
                    title: rec.title,
                    body_markdown: rec.body_markdown,
                    attachment_hashes: Vec::new(),
                    created_at_ms: rec.created_at_ms,
                    updated_at_ms: rec.updated_at_ms,
                    imported_from: Some(fingerprint.clone()),
                };

                let mut seen_in_draft = BTreeSet::new();
                for att in rec.attachments {
                    let hash = ContentHash::of_bytes(&att.bytes);
                    if !seen_in_draft.insert(hash.clone()) {
                        report.deduplicated_attachments += 1;
                        continue;
                    }
                    let blob_present = self.backend.get_blob(&hash)?.is_some();
                    let had_prior_live_ref = self
                        .state
                        .attachments
                        .get(&hash)
                        .is_some_and(|m| m.ref_count > 0);
                    if !blob_present {
                        self.backend.put_blob(&hash, &att.bytes)?;
                        if !had_prior_live_ref {
                            newly_written_blobs.push(hash.clone());
                        }
                    }
                    let staged_meta = delta.attachment_mut(&self.state, &hash);
                    if let Some(meta) = staged_meta.as_mut() {
                        let had_live_ref = meta.ref_count > 0 && blob_present;
                        if meta.ref_count == 0 {
                            meta.mime_type = att.mime_type;
                            meta.filename = att.filename;
                            meta.byte_len = att.bytes.len();
                        }
                        meta.ref_count += 1;
                        if had_live_ref {
                            report.deduplicated_attachments += 1;
                        } else {
                            report.stored_attachments += 1;
                        }
                    } else {
                        *staged_meta = Some(AttachmentMeta {
                            hash: hash.clone(),
                            mime_type: att.mime_type,
                            filename: att.filename,
                            byte_len: att.bytes.len(),
                            ref_count: 1,
                        });
                        report.stored_attachments += 1;
                    }
                    draft.attachment_hashes.push(hash);
                }

                delta.drafts.insert(draft_id, Some(draft));
                delta.imported_sources.insert(fingerprint);
                report.imported_drafts += 1;
            }
            Ok(delta)
        })();

        if let Err(err) = staged.and_then(|delta| self.commit(delta)) {
            for hash in newly_written_blobs {
                let _ = self.backend.delete_blob(&hash);
            }
            return Err(err);
        }
        Ok(report)
    }
}

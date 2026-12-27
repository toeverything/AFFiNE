//! Transfer planning and completion settlement for [`BlobSyncQueue`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use affine_store::{AccountScope, blob::matches_blob_sha256};

use crate::{
    blob_ingest::BlobUploadState,
    remote::{BlobReceiptKind, RemoteError},
    session::WorkspaceSession,
    space_sync::{
        blob_fetch::blobs_to_upload,
        blob_prefetch::PrefetchStoreOutcome,
        blob_queue_pass::{
            BlobDocuments, BlobWork, DEFAULT_UNKNOWN_DOWNLOAD_BYTES, DownloadTier, Fetched,
            RunningPass, TransferResult, backoff_ms, mark_failed_if_exhausted, merge_stopped_error,
            retry_after_error, schedule, set_state, stops_pass,
        },
    },
};

use super::{BlobPassReport, BlobSyncAccess, BlobSyncQueue};

impl BlobSyncQueue {
    /// Plan due uploads and downloads split into upload, foreground, background, and Tier-3
    /// prefetch queues.
    #[allow(clippy::type_complexity)]
    pub(super) fn plan(
        &mut self,
        session: &mut WorkspaceSession,
        access: BlobSyncAccess,
        docs: BlobDocuments<'_>,
        now_ms: i64,
        report: &mut BlobPassReport,
        mut existing: Option<&mut RunningPass>,
    ) -> (
        VecDeque<BlobWork>,
        VecDeque<BlobWork>,
        VecDeque<BlobWork>,
        VecDeque<BlobWork>,
    ) {
        let mut uploads = VecDeque::new();
        let mut foreground_downloads = VecDeque::new();
        let mut background_downloads = VecDeque::new();
        let mut prefetch_downloads = VecDeque::new();
        let mut planned_keys = BTreeSet::new();

        if access == BlobSyncAccess::ReadWrite {
            let keys = blobs_to_upload(&session.blobs);
            self.retry.retain(|key, _| keys.binary_search(key).is_ok());
            for key in keys {
                if existing
                    .as_deref()
                    .is_some_and(|pass| pass.contains_key(&key))
                    || !planned_keys.insert(key.clone())
                {
                    continue;
                }
                if self.retry.get(&key).is_some_and(|(_, at)| now_ms < *at) {
                    report.deferred += 1;
                    continue;
                }
                let Some((record, bytes)) = session.blobs.get_mut(&key) else {
                    continue;
                };
                if !matches_blob_sha256(&key, bytes) {
                    record.upload_state = BlobUploadState::Failed;
                    self.schedule_upload(&key, now_ms);
                    report.corrupt.push(key);
                    continue;
                }
                uploads.push_back(BlobWork::Upload {
                    key,
                    mime: record.mime_type.clone(),
                    bytes: bytes.clone(),
                });
            }
        }

        let missing = match docs {
            BlobDocuments::Open { foreground } => {
                let mut all = session.missing_blobs(None);
                if let Some(fg) = foreground {
                    all.extend(session.missing_blobs(Some(fg)));
                }
                all
            }
            BlobDocuments::Visible { doc: Some(doc), .. } => session.missing_blobs(Some(doc)),
            BlobDocuments::Visible { doc: None, .. } => BTreeMap::new(),
        };
        self.fetch_retry
            .retain(|key, (_, at)| now_ms < *at || missing.contains_key(key));
        if matches!(
            docs,
            BlobDocuments::Visible {
                cache_ready: false,
                ..
            }
        ) {
            return (
                uploads,
                foreground_downloads,
                background_downloads,
                prefetch_downloads,
            );
        }
        for (key, doc_id) in missing {
            let foreground = docs.is_foreground(&doc_id);
            if let Some(pass) = existing.as_deref_mut()
                && pass.contains_key(&key)
            {
                if foreground && let Some(address) = session.doc_address(&doc_id) {
                    pass.promote_background_to_foreground(&key, address, doc_id);
                }
                continue;
            }
            if !planned_keys.insert(key.clone()) {
                continue;
            }
            if self
                .fetch_retry
                .get(&key)
                .is_some_and(|(_, at)| now_ms < *at)
            {
                report.deferred += 1;
            } else if let Some(address) = session.doc_address(&doc_id) {
                let estimated_bytes = session
                    .blob_known_size(&key)
                    .unwrap_or(DEFAULT_UNKNOWN_DOWNLOAD_BYTES);
                let item = BlobWork::Download {
                    key,
                    address,
                    document: doc_id,
                    tier: if foreground {
                        DownloadTier::Foreground
                    } else {
                        DownloadTier::Background
                    },
                    read_local: matches!(docs, BlobDocuments::Open { .. }),
                    estimated_bytes,
                };
                if foreground {
                    foreground_downloads.push_back(item);
                } else {
                    background_downloads.push_back(item);
                }
            }
        }

        // Tier-3 background image prefetch: allowed even on mobile Home (`visible == None`) once
        // local catalog is seeded and policy/budget/network allow. Always `read_local: false`.
        if session.can_dispatch_prefetch_tier() {
            for (key, doc_id) in session.prefetch_candidates(now_ms, 8) {
                if existing
                    .as_deref()
                    .is_some_and(|pass| pass.contains_key(&key))
                    || !planned_keys.insert(key.clone())
                {
                    continue;
                }
                if let Some(address) = session.doc_address(&doc_id) {
                    prefetch_downloads.push_back(BlobWork::Download {
                        key,
                        address,
                        document: doc_id,
                        tier: DownloadTier::Prefetch,
                        read_local: false,
                        estimated_bytes: DEFAULT_UNKNOWN_DOWNLOAD_BYTES,
                    });
                }
            }
        }
        (
            uploads,
            foreground_downloads,
            background_downloads,
            prefetch_downloads,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply(
        &mut self,
        session: &mut WorkspaceSession,
        scope: &AccountScope,
        workspace_id: &str,
        key: &str,
        source_doc: Option<&str>,
        tier: Option<DownloadTier>,
        result: TransferResult,
        now_ms: i64,
        report: &mut BlobPassReport,
    ) {
        match result {
            TransferResult::Upload(Ok(receipt))
                if receipt.scope == *scope
                    && receipt.workspace_id == workspace_id
                    && receipt.key == key
                    && receipt.kind == BlobReceiptKind::Uploaded =>
            {
                session.record_blob_receipt(key, now_ms);
                self.retry.remove(key);
                report.uploaded.push(key.to_owned());
            }
            TransferResult::Upload(Ok(_)) => {
                set_state(session, key, BlobUploadState::Failed);
                self.schedule_upload(key, now_ms);
            }
            TransferResult::Upload(Err(error)) => {
                let state = if stops_pass(&error) {
                    BlobUploadState::Queued
                } else {
                    BlobUploadState::Failed
                };
                set_state(session, key, state);
                retry_after_error(&mut self.retry, key, now_ms, error, report);
            }
            TransferResult::Download(Err(error)) if tier == Some(DownloadTier::Prefetch) => {
                // Tier-3 failure isolation: cooldown only in `BlobPrefetchState`; NEVER call
                // `session.mark_blob_fetch_failed(key)`.
                session.record_prefetch_failure(key, now_ms, &error);
                if matches!(
                    error,
                    RemoteError::AccountDeleted
                        | RemoteError::PermissionRevoked
                        | RemoteError::SessionExpired
                ) {
                    merge_stopped_error(&mut report.stopped, error);
                }
            }
            TransferResult::Download(Err(error)) => {
                retry_after_error(&mut self.fetch_retry, key, now_ms, error, report);
                mark_failed_if_exhausted(&self.fetch_retry, session, key);
            }
            TransferResult::Download(Ok(fetched)) if tier == Some(DownloadTier::Prefetch) => {
                let (bytes, from_server) = match fetched {
                    Fetched::Stored(bytes) => (bytes, false),
                    Fetched::Server(bytes) => (bytes, true),
                };
                if session.is_blob_referenced(key) {
                    // User opened a doc referencing `key` while prefetch was in flight: promote
                    // directly to foreground `FetchedBlobs` so the editor displays it immediately.
                    if session.store_fetched_blob(key, bytes, from_server) {
                        self.fetch_retry.remove(key);
                        report.fetched.push(key.to_owned());
                    }
                } else if !session.is_prefetch_key_still_valid(key, source_doc) {
                    // Source doc was trashed, deleted, revoked, or dropped this image while the
                    // transfer was in flight: discard without staging or persisting.
                    return;
                } else {
                    match session.store_prefetched_blob_outcome(key, bytes) {
                        PrefetchStoreOutcome::Staged => {
                            report.prefetched.push(key.to_owned());
                        }
                        PrefetchStoreOutcome::PermanentSkip => {}
                        PrefetchStoreOutcome::StagingFull => {
                            session.record_prefetch_failure(
                                key,
                                now_ms,
                                &RemoteError::Protocol("prefetched blob rejected".into()),
                            );
                        }
                    }
                }
            }
            TransferResult::Download(Ok(fetched)) => {
                if !session.is_blob_referenced(key) {
                    return;
                }
                let (bytes, from_server) = match fetched {
                    Fetched::Stored(bytes) => (bytes, false),
                    Fetched::Server(bytes) => (bytes, true),
                };
                if session.store_fetched_blob(key, bytes, from_server) {
                    self.fetch_retry.remove(key);
                    report.fetched.push(key.to_owned());
                } else {
                    let at = now_ms.saturating_add(backoff_ms(&self.fetch_retry, key));
                    schedule(&mut self.fetch_retry, key, at);
                    mark_failed_if_exhausted(&self.fetch_retry, session, key);
                }
            }
        }
    }
}

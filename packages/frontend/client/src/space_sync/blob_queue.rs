//! Upload and download of workspace blobs for the signed-in account.
//!
//! A blob key is the SHA-256 content hash of its bytes. The queue checks the hash before an
//! upload and after a download, and accepts only a receipt for the same account, workspace, and
//! key. Blob receipts are tracked apart from document receipts: a blob that is not uploaded keeps
//! [`WorkspaceSession::sync_status`] at `Syncing`.
//!
//! A pass takes work from the session under its lock and runs up to
//! [`MAX_CONCURRENT_BLOB_TRANSFERS`] bounded concurrent requests without the lock, reserving a
//! slot for uploads when uploads are backlogged and a slot for the foreground document's
//! downloads. Each result goes back into the session after verifying the account and workspace.
//! A stop cancels every outstanding request and rejects late responses.

use std::{
    borrow::BorrowMut,
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use affine_store::{AccountScope, DocRoute, blob::matches_blob_sha256};

use super::blob_queue_pass::{
    BlobDocuments, BlobWork, DEFAULT_UNKNOWN_DOWNLOAD_BYTES, DownloadTier, Fetched, Ports,
    RunningPass, TransferResult, VisibleCache, backoff_ms, mark_failed_if_exhausted,
    merge_stopped_error, retry_after_error, schedule, set_state, stops_pass,
};
use crate::{
    ClientError, ClientResult,
    blob_ingest::BlobUploadState,
    doc_sync::SyncWake,
    remote::{AuthorizedBlobSource, BlobPort, BlobReceiptKind, RemoteError},
    session::WorkspaceSession,
};

/// Maximum concurrent blob transfer slots per workspace queue.
pub const MAX_CONCURRENT_BLOB_TRANSFERS: usize = 4;
/// Scheduling reservation budget across active in-flight transfers (16 MiB).
///
/// Uploads and known-size `Attachment` downloads reserve their exact byte length; unknown-size
/// `Image` downloads conservatively reserve `MAX_IN_FLIGHT_BLOB_BYTES / 2` (8 MiB, capping them
/// to at most 2 concurrent transfers), and a single item exceeding the budget runs exclusively when
/// no other slot is active. Streaming response body limits require a future streaming `BlobPort`.
pub const MAX_IN_FLIGHT_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// Concurrency and in-flight memory bounds for [`BlobSyncQueue`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobSyncLimits {
    pub max_concurrent: usize,
    pub max_in_flight_bytes: usize,
}

impl Default for BlobSyncLimits {
    fn default() -> Self {
        Self {
            max_concurrent: MAX_CONCURRENT_BLOB_TRANSFERS,
            max_in_flight_bytes: MAX_IN_FLIGHT_BLOB_BYTES,
        }
    }
}

/// A waker that starts a sync tick, so the tick polls the blob request that ended.
pub fn tick_waker(wake: SyncWake) -> Waker {
    struct TickWaker(SyncWake);
    impl std::task::Wake for TickWaker {
        fn wake(self: Arc<Self>) {
            self.0.wake();
        }
    }
    Waker::from(Arc::new(TickWaker(wake)))
}

/// The local blob store of a replica: SQLite on the native hosts, IndexedDB on the Web.
pub trait LocalBlobReader {
    /// The stored bytes of `key`, or `None` when the store has none or cannot read them.
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>>;
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BlobPassReport {
    pub uploaded: Vec<String>,
    /// Blobs whose bytes do not hash to their key. They are never uploaded, and the queue
    /// checks them again only at their retry time.
    pub corrupt: Vec<String>,
    /// Blobs that wait for their retry time.
    pub deferred: usize,
    /// Blobs that a document refers to and that came from the local store or the server.
    pub fetched: Vec<String>,
    /// Background-prefetched image blobs staged for durable persistence outside `FetchedBlobs`.
    pub prefetched: Vec<String>,
    /// The error that stopped the pass. Account errors go to the auth coordinator.
    pub stopped: Option<RemoteError>,
}

/// The requests that the host allows for this replica.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum BlobSyncAccess {
    Paused,
    ReadOnly,
    ReadWrite,
}

pub struct BlobSyncQueue {
    limits: BlobSyncLimits,
    last_workspace: Option<(AccountScope, String)>,
    retry: BTreeMap<String, (u32, i64)>,
    fetch_retry: BTreeMap<String, (u32, i64)>,
    running: Option<RunningPass>,
    visible_cache: Option<VisibleCache>,
}

impl Default for BlobSyncQueue {
    fn default() -> Self {
        Self::with_limits(BlobSyncLimits::default())
    }
}

impl std::fmt::Debug for BlobSyncQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobSyncQueue")
            .field("limits", &self.limits)
            .field("retry", &self.retry)
            .field("fetch_retry", &self.fetch_retry)
            .field("active_slots", &self.active_transfer_count())
            .finish()
    }
}

impl BlobSyncQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: BlobSyncLimits) -> Self {
        Self {
            limits,
            last_workspace: None,
            retry: BTreeMap::new(),
            fetch_retry: BTreeMap::new(),
            running: None,
            visible_cache: None,
        }
    }

    /// Number of currently active in-flight transfer slots.
    pub fn active_transfer_count(&self) -> usize {
        self.running.as_ref().map_or(0, |pass| pass.active.len())
    }

    /// Whether a pass waits for a request.
    pub fn is_running(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|pass| !pass.active.is_empty())
            || self
                .visible_cache
                .as_ref()
                .is_some_and(|cache| cache.read.is_some())
    }

    /// Cancel every outstanding request and leave its upload queued.
    pub fn stop(&mut self, session: Option<&mut WorkspaceSession>) {
        self.visible_cache = None;
        self.stop_network(session);
    }

    fn stop_network(&mut self, session: Option<&mut WorkspaceSession>) {
        if let (Some(pass), Some(session)) = (self.running.take(), session)
            && pass.belongs_to(session)
        {
            for transfer in pass.active {
                if transfer.meta.document.is_none() {
                    set_state(session, &transfer.meta.key, BlobUploadState::Queued);
                }
            }
        }
    }

    /// Send the requests that `access` permits and apply each result as soon as it arrives.
    /// A replica without the write lease can still read local and remote blobs.
    pub fn poll(
        &mut self,
        session: &Mutex<WorkspaceSession>,
        access: BlobSyncAccess,
        ports: impl FnOnce() -> Ports,
        waker: &Waker,
        now_ms: i64,
    ) -> ClientResult<Option<BlobPassReport>> {
        let mut ports = Some(ports);
        self.poll_documents(
            session,
            access,
            BlobDocuments::Open { foreground: None },
            &mut || ports.take().map(|f| f()),
            waker,
            now_ms,
        )
    }

    /// Poll with a per-slot ports factory so up to [`MAX_CONCURRENT_BLOB_TRANSFERS`] transfers
    /// run concurrently in one pass, prioritizing `foreground_doc` and reserving upload capacity.
    pub fn poll_concurrent(
        &mut self,
        session: &Mutex<WorkspaceSession>,
        access: BlobSyncAccess,
        foreground_doc: Option<&str>,
        ports: impl Fn() -> Ports,
        waker: &Waker,
        now_ms: i64,
    ) -> ClientResult<Option<BlobPassReport>> {
        self.poll_documents(
            session,
            access,
            BlobDocuments::Open {
                foreground: foreground_doc,
            },
            &mut || Some(ports()),
            waker,
            now_ms,
        )
    }

    /// Read the visible document's cached blobs independently of remote transfers.
    /// Upload as usual. `None` skips downloads.
    pub fn poll_visible(
        &mut self,
        session: &Mutex<impl BorrowMut<WorkspaceSession>>,
        access: BlobSyncAccess,
        visible: Option<&str>,
        ports: impl Fn() -> Ports,
        waker: &Waker,
        now_ms: i64,
    ) -> ClientResult<Option<BlobPassReport>> {
        let (cache_ready, cached) =
            self.poll_visible_cache(session, access, visible, &ports, waker)?;
        let mut report = self.poll_documents(
            session,
            access,
            BlobDocuments::Visible {
                doc: visible,
                cache_ready,
            },
            &mut || Some(ports()),
            waker,
            now_ms,
        )?;
        if !cached.is_empty() {
            report
                .get_or_insert_with(BlobPassReport::default)
                .fetched
                .extend(cached);
        }
        Ok(report)
    }

    fn poll_visible_cache(
        &mut self,
        session: &Mutex<impl BorrowMut<WorkspaceSession>>,
        access: BlobSyncAccess,
        visible: Option<&str>,
        ports: &impl Fn() -> Ports,
        waker: &Waker,
    ) -> ClientResult<(bool, Vec<String>)> {
        let Some(doc) = visible.filter(|_| access != BlobSyncAccess::Paused) else {
            self.visible_cache = None;
            return Ok((true, Vec::new()));
        };
        let lock = || {
            session
                .lock()
                .map_err(|_| ClientError::Store("Cannot read the workspace".into()))
        };
        let mut held = lock()?;
        let workspace: &mut WorkspaceSession = (*held).borrow_mut();
        let Some(scope) = &workspace.sync_scope else {
            self.visible_cache = None;
            return Ok((true, Vec::new()));
        };
        if self.visible_cache.as_ref().is_none_or(|cache| {
            &cache.scope != scope || cache.workspace != workspace.space_id || cache.document != doc
        }) {
            self.visible_cache = Some(VisibleCache {
                scope: scope.clone(),
                workspace: workspace.space_id.clone(),
                document: doc.to_owned(),
                checked: BTreeSet::new(),
                read: None,
            });
        }
        let Some(cache) = &mut self.visible_cache else {
            return Ok((true, Vec::new()));
        };
        let mut cached = Vec::new();
        loop {
            if let Some(read) = cache.read.as_mut() {
                drop(held);
                let result = read.as_mut().poll(&mut Context::from_waker(waker));
                let Poll::Ready(bytes) = result else {
                    return Ok((false, cached));
                };
                cache.read = None;
                held = lock()?;
                let workspace: &mut WorkspaceSession = (*held).borrow_mut();
                if workspace.sync_scope.as_ref() != Some(&cache.scope)
                    || workspace.space_id != cache.workspace
                {
                    self.visible_cache = None;
                    return Ok((false, cached));
                }
                for (key, bytes) in bytes {
                    if workspace.store_fetched_blob(&key, bytes, false) {
                        cached.push(key);
                    }
                }
            }
            let workspace: &mut WorkspaceSession = (*held).borrow_mut();
            let missing = workspace.missing_blobs(Some(doc));
            cache.checked.retain(|key| missing.contains_key(key));
            let keys: Vec<_> = missing
                .into_keys()
                .filter(|key| cache.checked.insert(key.clone()))
                .collect();
            if keys.is_empty() {
                return Ok((true, cached));
            }
            let (_, mut store) = ports();
            cache.read = Some(Box::pin(async move {
                let mut found = Vec::new();
                for key in keys {
                    if let Some(bytes) = store.read_blob(&key).await {
                        found.push((key, bytes));
                    }
                }
                found
            }));
        }
    }

    fn poll_documents(
        &mut self,
        session: &Mutex<impl BorrowMut<WorkspaceSession>>,
        access: BlobSyncAccess,
        docs: BlobDocuments<'_>,
        ports_factory: &mut dyn FnMut() -> Option<Ports>,
        waker: &Waker,
        now_ms: i64,
    ) -> ClientResult<Option<BlobPassReport>> {
        let lock = || {
            session
                .lock()
                .map_err(|_| ClientError::Store("Cannot read the workspace".into()))
        };
        if let Some(pass) = &mut self.running {
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            if !pass.belongs_to(session) {
                self.stop_network(None);
                return Ok(None);
            }
            if access == BlobSyncAccess::Paused {
                self.stop_network(Some(session));
                return Ok(None);
            }
            if access == BlobSyncAccess::ReadOnly {
                pass.cancel_active_uploads(session);
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            pass.cancel_disallowed_downloads(session, docs, allow_prefetch);
            if pass.active.is_empty() && !pass.has_queued() {
                self.running = None;
            }
        }
        if access == BlobSyncAccess::Paused {
            return Ok(None);
        }

        let mut report = BlobPassReport::default();
        {
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(scope) = session.sync_scope.clone() else {
                self.stop_network(None);
                return Ok(None);
            };
            let workspace_id = session.space_id.clone();
            let ws_key = (scope.clone(), workspace_id.clone());
            if self.last_workspace.as_ref() != Some(&ws_key) {
                self.retry.clear();
                self.fetch_retry.clear();
                self.last_workspace = Some(ws_key);
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            if self.running.is_none() {
                let (uploads, foreground_downloads, background_downloads, prefetch_downloads) =
                    self.plan(session, access, docs, now_ms, &mut report, None);
                if !uploads.is_empty()
                    || !foreground_downloads.is_empty()
                    || !background_downloads.is_empty()
                    || !prefetch_downloads.is_empty()
                {
                    let mut pass = RunningPass {
                        scope,
                        workspace_id,
                        session_instance_id: session.blob_prefetch.instance_id,
                        uploads,
                        foreground_downloads,
                        background_downloads,
                        prefetch_downloads,
                        active: Vec::new(),
                        in_flight_keys: BTreeSet::new(),
                        in_flight_bytes: 0,
                        idle_ports: Vec::new(),
                    };
                    pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
                    if !pass.active.is_empty() {
                        self.running = Some(pass);
                    }
                }
            } else if let Some(mut pass) = self.running.take() {
                pass.reclassify_downloads(docs);
                let (uploads, fg, bg, prefetch) =
                    self.plan(session, access, docs, now_ms, &mut report, Some(&mut pass));
                pass.uploads.extend(uploads);
                pass.foreground_downloads.extend(fg);
                pass.background_downloads.extend(bg);
                pass.prefetch_downloads.extend(prefetch);
                pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
                if !pass.active.is_empty() {
                    self.running = Some(pass);
                }
            }
        }

        let mut completed = false;
        let mut cx = Context::from_waker(waker);
        while let Some(pass) = self.running.as_mut() {
            let mut ready = Vec::new();
            let mut idx = 0;
            while idx < pass.active.len() {
                if let Poll::Ready((ports, result)) =
                    pass.active[idx].request.as_mut().poll(&mut cx)
                {
                    let finished = pass.active.swap_remove(idx);
                    ready.push((finished.meta, ports, result));
                } else {
                    idx += 1;
                }
            }
            if ready.is_empty() {
                break;
            }
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(mut pass) = self.running.take().filter(|p| p.belongs_to(session)) else {
                // Workspace or account changed while transfers ran: reject late responses.
                break;
            };
            completed = true;
            // Settle every ready transfer in this turn before acting on any pass-stopping error so
            // sibling upload receipts and downloads are never dropped.
            for (meta, ports, result) in ready {
                pass.in_flight_keys.remove(&meta.key);
                pass.in_flight_bytes = pass.in_flight_bytes.saturating_sub(meta.estimated_bytes);
                pass.idle_ports.push(ports);
                self.apply(
                    session,
                    &pass.scope,
                    &pass.workspace_id,
                    &meta.key,
                    meta.document.as_deref(),
                    meta.tier,
                    result,
                    now_ms,
                    &mut report,
                );
            }
            if report.stopped.is_some() {
                for transfer in pass.active {
                    if transfer.meta.document.is_none() {
                        set_state(session, &transfer.meta.key, BlobUploadState::Queued);
                    }
                }
                break;
            }
            let allow_prefetch = session.can_dispatch_prefetch_tier();
            pass.cancel_disallowed_downloads(session, docs, allow_prefetch);
            pass.fill_slots(session, self.limits, allow_prefetch, ports_factory);
            if !pass.active.is_empty() {
                self.running = Some(pass);
            }
        }
        Ok((completed || report != BlobPassReport::default()).then_some(report))
    }

    /// Plan due uploads and downloads split into upload, foreground, background, and Tier-3
    /// prefetch queues.
    #[allow(clippy::type_complexity)]
    fn plan(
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
            let keys = super::blob_fetch::blobs_to_upload(&session.blobs);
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
    fn apply(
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
                        super::blob_prefetch::PrefetchStoreOutcome::Staged => {
                            report.prefetched.push(key.to_owned());
                        }
                        super::blob_prefetch::PrefetchStoreOutcome::PermanentSkip => {}
                        super::blob_prefetch::PrefetchStoreOutcome::StagingFull => {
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

    fn schedule_upload(&mut self, key: &str, now_ms: i64) {
        let at = now_ms.saturating_add(backoff_ms(&self.retry, key));
        schedule(&mut self.retry, key, at);
    }
}

impl BlobSyncQueue {
    /// Download a blob through a source that belongs to `scope` and check its content hash.
    pub async fn download_verified(
        port: &mut dyn BlobPort,
        scope: &AccountScope,
        source: &AuthorizedBlobSource,
        key: &str,
    ) -> ClientResult<Vec<u8>> {
        let address = match source {
            AuthorizedBlobSource::Current(address)
            | AuthorizedBlobSource::History { address, .. } => address,
        };
        if &address.scope != scope || !matches!(address.route, DocRoute::Workspace { .. }) {
            return Err(ClientError::SyncOriginMismatch);
        }
        let bytes = port.download(source, key).await?;
        if !matches_blob_sha256(key, &bytes) {
            return Err(RemoteError::Protocol("blob content does not match its key".into()).into());
        }
        Ok(bytes)
    }
}

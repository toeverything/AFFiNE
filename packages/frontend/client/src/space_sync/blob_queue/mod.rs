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

mod plan;
mod poll;

use std::{
    borrow::BorrowMut,
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::Waker,
};

use affine_store::{AccountScope, DocRoute, blob::matches_blob_sha256};

use crate::{
    ClientError, ClientResult,
    blob_ingest::BlobUploadState,
    doc_sync::SyncWake,
    remote::{AuthorizedBlobSource, BlobPort, RemoteError},
    session::WorkspaceSession,
    space_sync::blob_queue_pass::{
        BlobDocuments, Ports, RunningPass, VisibleCache, backoff_ms, schedule, set_state,
    },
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

    pub(super) fn stop_network(&mut self, session: Option<&mut WorkspaceSession>) {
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

    pub(super) fn schedule_upload(&mut self, key: &str, now_ms: i64) {
        let at = now_ms.saturating_add(backoff_ms(&self.retry, key));
        schedule(&mut self.retry, key, at);
    }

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

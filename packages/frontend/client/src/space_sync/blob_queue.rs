//! Upload and download of workspace blobs for the signed-in account.
//!
//! A blob key is the SHA-256 content hash of its bytes. The queue checks the hash before an
//! upload and after a download, and accepts only a receipt for the same account, workspace, and
//! key. Blob receipts are tracked apart from document receipts: a blob that is not uploaded keeps
//! [`WorkspaceSession::sync_status`] at `Syncing`.
//!
//! A pass takes work from the session under its lock and runs requests without the lock.
//! Each result goes back into the session before the queue polls another request.
//! A host polls the queue at each tick with a waker that starts the next tick.
//! A stop cancels the outstanding request. It keeps the results already in the session.

use std::{
    borrow::BorrowMut,
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use affine_store::{AccountScope, DocAddress, DocRoute, blob::matches_blob_sha256};

use crate::{
    ClientError, ClientResult,
    blob_ingest::BlobUploadState,
    doc_sync::SyncWake,
    remote::{AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, RemoteError},
    session::WorkspaceSession,
};

const RETRY_BASE_MS: i64 = 500;
const RETRY_MAX_MS: i64 = 30_000;
const BLOB_DOWNLOAD_MISSES_SHOWN_FAILED: u32 = 3;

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

enum BlobWork {
    Upload {
        key: String,
        mime: String,
        bytes: Arc<Vec<u8>>,
    },
    Download {
        key: String,
        address: DocAddress,
        document: String,
        read_local: bool,
    },
}

enum Fetched {
    Stored(Vec<u8>),
    Server(Vec<u8>),
}

enum TransferResult {
    Upload(Result<BlobReceipt, RemoteError>),
    Download(Result<Fetched, RemoteError>),
}

type Ports = (Box<dyn BlobPort>, Box<dyn LocalBlobReader>);
type Request = Pin<Box<dyn Future<Output = (Ports, TransferResult)>>>;

struct Transfer {
    key: String,
    document: Option<String>,
    request: Request,
}

#[derive(Clone, Copy)]
enum BlobDocuments<'a> {
    Open,
    Visible {
        doc: Option<&'a str>,
        cache_ready: bool,
    },
}

impl BlobDocuments<'_> {
    fn allows(self, document: &str) -> bool {
        match self {
            Self::Open => true,
            Self::Visible { doc, .. } => doc == Some(document),
        }
    }
}

struct RunningPass {
    scope: AccountScope,
    workspace_id: String,
    remaining: VecDeque<BlobWork>,
    transfer: Transfer,
}

type CacheRead = Pin<Box<dyn Future<Output = Vec<(String, Vec<u8>)>>>>;

struct VisibleCache {
    scope: AccountScope,
    workspace: String,
    document: String,
    checked: BTreeSet<String>,
    read: Option<CacheRead>,
}

impl RunningPass {
    fn belongs_to(&self, session: &WorkspaceSession) -> bool {
        session.sync_scope.as_ref() == Some(&self.scope) && session.space_id == self.workspace_id
    }
}

#[derive(Default)]
pub struct BlobSyncQueue {
    retry: BTreeMap<String, (u32, i64)>,
    fetch_retry: BTreeMap<String, (u32, i64)>,
    running: Option<RunningPass>,
    visible_cache: Option<VisibleCache>,
}

impl std::fmt::Debug for BlobSyncQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobSyncQueue")
            .field("retry", &self.retry)
            .field("fetch_retry", &self.fetch_retry)
            .field("running", &self.running.is_some())
            .finish()
    }
}

/// Whether an error ends the pass: the next pass runs when the account or the network allows.
fn stops_pass(error: &RemoteError) -> bool {
    !matches!(
        error,
        RemoteError::Protocol(_) | RemoteError::UnsupportedServerVersion
    )
}

impl BlobSyncQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a pass waits for a request.
    pub fn is_running(&self) -> bool {
        self.running.is_some()
            || self
                .visible_cache
                .as_ref()
                .is_some_and(|cache| cache.read.is_some())
    }

    /// Cancel the outstanding request and leave its upload queued.
    pub fn stop(&mut self, session: Option<&mut WorkspaceSession>) {
        self.visible_cache = None;
        self.stop_network(session);
    }

    fn stop_network(&mut self, session: Option<&mut WorkspaceSession>) {
        if let (Some(pass), Some(session)) = (self.running.take(), session)
            && pass.belongs_to(session)
            && pass.transfer.document.is_none()
        {
            set_state(session, &pass.transfer.key, BlobUploadState::Queued);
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
        self.poll_documents(session, access, BlobDocuments::Open, ports, waker, now_ms)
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
            ports,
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
        ports: impl FnOnce() -> Ports,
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
            if access == BlobSyncAccess::Paused
                || (access == BlobSyncAccess::ReadOnly && pass.transfer.document.is_none())
                || pass
                    .transfer
                    .document
                    .as_deref()
                    .is_some_and(|doc| !docs.allows(doc))
            {
                self.stop_network(Some(session));
            } else if matches!(docs, BlobDocuments::Visible { .. }) {
                pass.remaining.retain(|item| match item {
                    BlobWork::Upload { .. } => true,
                    BlobWork::Download { document, .. } => docs.allows(document),
                });
            }
        }
        if access == BlobSyncAccess::Paused {
            return Ok(None);
        }

        let mut report = BlobPassReport::default();
        if self.running.is_none() {
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(scope) = session.sync_scope.clone() else {
                return Ok(None);
            };
            let workspace_id = session.space_id.clone();
            let mut remaining = self.plan(session, access, docs, now_ms, &mut report);
            let Some(item) = remaining.pop_front() else {
                return Ok((report != BlobPassReport::default()).then_some(report));
            };
            let transfer = start_transfer(session, item, ports(), &scope, &workspace_id);
            self.running = Some(RunningPass {
                scope,
                workspace_id,
                remaining,
                transfer,
            });
        }
        let mut completed = false;
        let mut cx = Context::from_waker(waker);
        while let Some(pass) = self.running.as_mut() {
            let Poll::Ready((ports, result)) = pass.transfer.request.as_mut().poll(&mut cx) else {
                break;
            };
            let mut session = lock()?;
            let session: &mut WorkspaceSession = (*session).borrow_mut();
            let Some(mut pass) = self.running.take().filter(|p| p.belongs_to(session)) else {
                break;
            };
            completed = true;
            self.apply(session, &pass, result, now_ms, &mut report);
            if report.stopped.is_some() {
                break;
            }
            if let Some(item) = pass.remaining.pop_front() {
                pass.transfer =
                    start_transfer(session, item, ports, &pass.scope, &pass.workspace_id);
                self.running = Some(pass);
            }
        }
        Ok((completed || report != BlobPassReport::default()).then_some(report))
    }

    /// Plan due uploads first, then the reads of blobs that the open documents need.
    fn plan(
        &mut self,
        session: &mut WorkspaceSession,
        access: BlobSyncAccess,
        docs: BlobDocuments<'_>,
        now_ms: i64,
        report: &mut BlobPassReport,
    ) -> VecDeque<BlobWork> {
        let mut work = VecDeque::new();
        if access == BlobSyncAccess::ReadWrite {
            let keys = super::blob_fetch::blobs_to_upload(&session.blobs);
            self.retry.retain(|key, _| keys.binary_search(key).is_ok());
            for key in keys {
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
                work.push_back(BlobWork::Upload {
                    key,
                    mime: record.mime_type.clone(),
                    bytes: bytes.clone(),
                });
            }
        }
        let missing = match docs {
            BlobDocuments::Open => session.missing_blobs(None),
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
            return work;
        }
        for (key, doc_id) in missing {
            if self
                .fetch_retry
                .get(&key)
                .is_some_and(|(_, at)| now_ms < *at)
            {
                report.deferred += 1;
            } else if let Some(address) = session.doc_address(&doc_id) {
                work.push_back(BlobWork::Download {
                    key,
                    address,
                    document: doc_id,
                    read_local: matches!(docs, BlobDocuments::Open),
                });
            }
        }
        work
    }

    fn apply(
        &mut self,
        session: &mut WorkspaceSession,
        pass: &RunningPass,
        result: TransferResult,
        now_ms: i64,
        report: &mut BlobPassReport,
    ) {
        let key = &pass.transfer.key;
        match result {
            TransferResult::Upload(Ok(receipt))
                if receipt.scope == pass.scope
                    && receipt.workspace_id == pass.workspace_id
                    && receipt.key == *key
                    && receipt.kind == BlobReceiptKind::Uploaded =>
            {
                session.record_blob_receipt(key, now_ms);
                self.retry.remove(key);
                report.uploaded.push(key.clone());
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
            TransferResult::Download(Err(error)) => {
                retry_after_error(&mut self.fetch_retry, key, now_ms, error, report);
                mark_failed_if_exhausted(&self.fetch_retry, session, key);
            }
            TransferResult::Download(Ok(fetched)) => {
                let (bytes, from_server) = match fetched {
                    Fetched::Stored(bytes) => (bytes, false),
                    Fetched::Server(bytes) => (bytes, true),
                };
                if session.store_fetched_blob(key, bytes, from_server) {
                    self.fetch_retry.remove(key);
                    report.fetched.push(key.clone());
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

fn set_state(session: &mut WorkspaceSession, key: &str, state: BlobUploadState) {
    if let Some((record, _)) = session.blobs.get_mut(key) {
        record.upload_state = state;
    }
}

fn backoff_ms(retry: &BTreeMap<String, (u32, i64)>, key: &str) -> i64 {
    let attempts = retry.get(key).map_or(0, |(n, _)| *n).min(16);
    RETRY_BASE_MS
        .saturating_mul(1_i64 << attempts)
        .min(RETRY_MAX_MS)
}

fn mark_failed_if_exhausted(
    retry: &BTreeMap<String, (u32, i64)>,
    session: &mut WorkspaceSession,
    key: &str,
) {
    if retry
        .get(key)
        .is_some_and(|(attempts, _)| *attempts >= BLOB_DOWNLOAD_MISSES_SHOWN_FAILED)
    {
        session.mark_blob_fetch_failed(key);
    }
}

fn schedule(retry: &mut BTreeMap<String, (u32, i64)>, key: &str, at_ms: i64) {
    let entry = retry.entry(key.to_string()).or_insert((0, at_ms));
    entry.0 = entry.0.saturating_add(1);
    entry.1 = at_ms;
}

fn retry_after_error(
    retry: &mut BTreeMap<String, (u32, i64)>,
    key: &str,
    now_ms: i64,
    error: RemoteError,
    report: &mut BlobPassReport,
) {
    let delay = match error {
        RemoteError::RateLimited {
            retry_after_ms: Some(ms),
        } => i64::try_from(ms).unwrap_or(i64::MAX),
        _ => backoff_ms(retry, key),
    };
    schedule(retry, key, now_ms.saturating_add(delay));
    if stops_pass(&error) {
        report.stopped = Some(error);
    }
}

fn start_transfer(
    session: &mut WorkspaceSession,
    work: BlobWork,
    mut ports: Ports,
    scope: &AccountScope,
    workspace_id: &str,
) -> Transfer {
    match work {
        BlobWork::Upload { key, mime, bytes } => {
            set_state(session, &key, BlobUploadState::Uploading);
            let (scope, workspace_id, name) = (scope.clone(), workspace_id.to_owned(), key.clone());
            Transfer {
                key,
                document: None,
                request: Box::pin(async move {
                    let result = ports
                        .0
                        .upload(&scope, &workspace_id, &name, &mime, bytes.as_ref().clone())
                        .await;
                    (ports, TransferResult::Upload(result))
                }),
            }
        }
        BlobWork::Download {
            key,
            address,
            document,
            read_local,
        } => {
            let (scope, name) = (scope.clone(), key.clone());
            Transfer {
                key,
                document: Some(document),
                request: Box::pin(async move {
                    let result = if read_local
                        && let Some(bytes) = ports.1.read_blob(&name).await
                        && matches_blob_sha256(&name, &bytes)
                    {
                        Ok(Fetched::Stored(bytes))
                    } else {
                        let source = AuthorizedBlobSource::Current(address);
                        BlobSyncQueue::download_verified(ports.0.as_mut(), &scope, &source, &name)
                            .await
                            .map(Fetched::Server)
                            .map_err(|error| match error {
                                ClientError::Remote(error) => error,
                                other => RemoteError::Protocol(other.to_string()),
                            })
                    };
                    (ports, TransferResult::Download(result))
                }),
            }
        }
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

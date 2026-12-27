//! The SQLite replica of one cloud workspace of one account.
//!
//! The replica database is `<data>/workspaces/workspace/<account>/<id>.db`. `<account>` is the
//! sanitized origin and a digest of the origin and the user ID ([`account_dir`]), so two
//! accounts never share a database, also for a workspace that both can open. The shell and the replica share the
//! `WorkspaceSession` and the editor queue. The replica session is the one writer of the
//! database while the replica is open.
//!
//! Each `resume` and `stop` starts a new sync epoch. A tick runs only in the epoch that started
//! it and reports only to that epoch, so a tick that the runtime runs late sends nothing for a
//! stopped account and reports no error of an earlier session.

use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Waker,
};

use affine_client::{
    ClientError, ClientResult, HostBridge, HostKind, LiveDocReader, SqliteSyncHost,
    SqliteWorkspaceStore, WorkspaceSession, WorkspaceSyncProgress, WorkspaceSyncStatus,
    auth::TokenStamp,
    doc_sync::{SyncWake, WsEvent},
    remote::{BlobPort, OpaqueEventLink, OpaqueLinkGuard, RemoteError},
    space_sync::{
        BlobPrewarmBudget, BlobSyncAccess, BlobSyncQueue, DESKTOP_FETCHED_BLOB_BUDGET_BYTES,
        LocalBlobBatchOutcome, LocalBlobBatchReader, LocalBlobReader, tick_waker,
    },
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::doc_store::{PendingUpdates, flush_pending_updates, merge_pending_updates};
use affine_store::{
    AccountScope, PeerSyncEvent, PeerSyncState, blob::compute_sha256_hex,
    sqlite::sanitize_peer_name,
};
use futures::FutureExt as _;
use tokio::{runtime::Handle, task::JoinHandle};

use super::{
    host::{CloudShared, Key},
    sockets::SocketHost,
    transport::{SocketEvent, socket_url},
};

/// The directory name of the replicas of one account: the sanitized origin for people to read,
/// and the first 32 hex digits of the SHA-256 of the canonical origin and the user ID. The
/// digest tells apart two origins that sanitize to the same name.
pub(crate) fn account_dir(scope: &AccountScope) -> String {
    let account = format!("{}\0{}", scope.origin.as_str(), scope.user_id);
    let digest = compute_sha256_hex(account.as_bytes());
    format!(
        "{}-{}",
        sanitize_peer_name(scope.origin.as_str()),
        &digest[..32]
    )
}

/// The directory of the replicas of one account.
pub(crate) fn account_path(data_dir: &Path, scope: &AccountScope) -> PathBuf {
    data_dir
        .join("workspaces")
        .join("workspace")
        .join(account_dir(scope))
}

/// A database that an open made and that no replica took yet. When the caller drops the open,
/// or the session fails to load, the runtime drops this, and this closes the database there.
struct Unclaimed {
    store: Arc<SqliteWorkspaceStore>,
    runtime: Handle,
    claimed: bool,
}

impl Unclaimed {
    fn claim(mut self) -> Arc<SqliteWorkspaceStore> {
        self.claimed = true;
        self.store.clone()
    }
}

impl Drop for Unclaimed {
    fn drop(&mut self) {
        if !self.claimed {
            let store = self.store.clone();
            self.runtime.spawn(async move { store.close().await });
        }
    }
}

/// Page cache of the read-only connection that opens pages for the windows, in KiB.
const LIVE_READER_CACHE_KIB: u32 = 2_000;

/// A tick result and the sync epoch that started the tick.
type Tick = JoinHandle<(u64, ClientResult<Vec<PeerSyncEvent>>)>;

pub(crate) struct Replica {
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub editor: PendingUpdates,
    store: Arc<SqliteWorkspaceStore>,
    /// Opens pages for the windows while a tick holds the session.
    reader: LiveDocReader,
    sync: SqliteSyncHost,
    sockets: Arc<Mutex<SocketHost>>,
    url: String,
    runtime: Handle,
    /// Sync runs while the account has a credential and the workspace is not sealed.
    active: bool,
    /// The host should start sync when it has a fresh credential.
    pub(crate) wants_sync: bool,
    auth_signal: Arc<AtomicBool>,
    /// The sync epoch. `resume` and `stop` start a new one.
    epoch: Arc<AtomicU64>,
    /// The last sample from the store worker, stamped with its connection epoch.
    progress: Arc<Mutex<Option<(u64, WorkspaceSyncProgress)>>>,
    /// The tick that runs on the runtime.
    tick: Option<Tick>,
    /// The custom event link of the peer: on while the replica syncs, closed with the replica,
    /// also while a window still holds the session.
    events: Option<OpaqueLinkGuard>,
    /// The blob uploads and downloads of the replica. They run on the UI thread, where the
    /// ports run, while the replica syncs.
    blobs: BlobSyncQueue,
    prefetch_bootstrap: Option<JoinHandle<()>>,
}

/// The blobs of the replica database, read on the store runtime.
#[derive(Clone)]
struct StoredBlobs {
    store: Arc<SqliteWorkspaceStore>,
    runtime: Handle,
}

impl LocalBlobReader for StoredBlobs {
    fn read_blob<'a>(
        &'a mut self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Vec<u8>>> + 'a>> {
        let (store, key) = (self.store.clone(), key.to_owned());
        let read = self
            .runtime
            .spawn(async move { store.get_blob(&key).await });
        Box::pin(async move { read.await.ok()?.ok()?.map(|blob| blob.data) })
    }
}

impl LocalBlobBatchReader for StoredBlobs {
    fn read_blobs_batch(
        &self,
        keys: &[String],
        budget: &BlobPrewarmBudget,
    ) -> LocalBlobBatchOutcome {
        let store = self.store.clone();
        let keys = keys.to_vec();
        let budget = *budget;
        let fut = async move {
            affine_client::space_sync::read_sqlite_blobs_batch_bounded(&store, &keys, &budget).await
        };
        match tokio::runtime::Handle::try_current() {
            Ok(_) => std::thread::scope(|scope| {
                scope
                    .spawn(|| self.runtime.block_on(fut))
                    .join()
                    .unwrap_or_default()
            }),
            Err(_) => self.runtime.block_on(fut),
        }
    }
}

fn lock_error<T>(_: T) -> ClientError {
    ClientError::Store("Cannot read the workspace replica".into())
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Replica {
    /// Open the replica on the runtime, load its session, and bind its document peer. A caller
    /// that drops the open before it ends leaves no open database: the runtime closes it.
    pub(crate) async fn open(
        data_dir: std::path::PathBuf,
        scope: AccountScope,
        workspace_id: String,
        sockets: SocketHost,
        events: Option<OpaqueEventLink>,
        runtime: Handle,
        now_ms: i64,
    ) -> ClientResult<Self> {
        let auth_signal = Arc::new(AtomicBool::new(false));
        let guard = events.as_ref().map(OpaqueEventLink::guard);
        let client_id = blocksuite_playground_doc::try_random_client_id()
            .map_err(|error| ClientError::Store(format!("making a client ID: {error}")))?;
        let task = {
            let scope = scope.clone();
            let runtime = runtime.clone();
            let auth_signal = auth_signal.clone();
            runtime.clone().spawn(async move {
                let server = sanitize_peer_name(scope.origin.as_str());
                // From here on, a dropped open closes the database.
                let store = Unclaimed {
                    store: Arc::new(
                        SqliteWorkspaceStore::open(
                            &data_dir,
                            "workspace",
                            &account_dir(&scope),
                            &workspace_id,
                        )
                        .await?,
                    ),
                    runtime,
                    claimed: false,
                };
                let mut session = store
                    .store
                    .load_workspace_session(
                        &scope.user_id,
                        client_id,
                        HostKind::Native,
                        &server,
                        scope.origin.as_str(),
                        now_ms,
                    )
                    .await?;
                // The uploads that an earlier process left go up again.
                store
                    .store
                    .restore_pending_blob_uploads(&mut session, now_ms)
                    .await?;
                session.set_fetched_blob_budget(DESKTOP_FETCHED_BLOB_BUDGET_BYTES);
                super::blob_prefetch::configure_desktop_prefetch(&mut session);
                session.set_local_blob_batch_reader(Arc::new(StoredBlobs {
                    store: store.store.clone(),
                    runtime: store.runtime.clone(),
                }));
                LegacyDocumentPeer::bind_workspace_with_signals(
                    &mut session,
                    events,
                    Some(Arc::new(move |_| {
                        auth_signal.store(true, Ordering::Release)
                    })),
                )?;
                Ok::<_, ClientError>((store, session))
            })
        };
        let (store, mut session) = task
            .await
            .map_err(|error| ClientError::Store(error.to_string()))??;
        let store = store.claim();
        let reader = if cfg!(unix) {
            let path = store.storage().path();
            LiveDocReader::new(path, LIVE_READER_CACHE_KIB, runtime.clone())
        } else {
            LiveDocReader::over_writer(&store, runtime.clone())
        };
        session.set_live_doc_reader(reader.clone());
        let sockets = Arc::new(Mutex::new(sockets));
        let url = socket_url(&scope.origin);
        let bridge: Arc<Mutex<dyn HostBridge + Send>> = sockets.clone();
        let sync = SqliteSyncHost::new(store.clone(), bridge, url.clone(), runtime.clone());
        let session = Arc::new(Mutex::new(session));
        let prefetch_bootstrap = Some(super::blob_prefetch::spawn_desktop_prefetch_bootstrap(
            store.clone(),
            session.clone(),
            sockets.clone(),
            &runtime,
        ));
        Ok(Self {
            session,
            editor: PendingUpdates::default(),
            store,
            reader,
            sync,
            sockets,
            url,
            runtime,
            active: false,
            wants_sync: false,
            auth_signal,
            epoch: Arc::default(),
            progress: Arc::default(),
            tick: None,
            events: guard,
            blobs: BlobSyncQueue::new(),
            prefetch_bootstrap,
        })
    }

    /// Start a new sync epoch. A tick of an earlier epoch does nothing and reports nothing.
    fn next_epoch(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn set_events_enabled(&self, enabled: bool) {
        if let Some(events) = &self.events {
            events.set_enabled(enabled);
        }
    }

    /// Install the access token and connect the document peer.
    pub(crate) fn resume(
        &mut self,
        token: Option<String>,
        stamp: Option<TokenStamp>,
        now_ms: i64,
    ) -> ClientResult<()> {
        if self.active
            && lock(&self.sockets)
                .next_stamp
                .map(|stamp| stamp.session_epoch)
                != stamp.map(|stamp| stamp.session_epoch)
        {
            self.stop(now_ms)?;
        }
        self.next_epoch();
        let mut session = self.session.lock().map_err(lock_error)?;
        let mut sockets = lock(&self.sockets);
        sockets.next_stamp = stamp;
        self.auth_signal.store(false, Ordering::Release);
        session.refresh_sync_credentials(&mut *sockets, &self.url, token, now_ms)?;
        session.connect_sync(&mut *sockets, &self.url, now_ms)?;
        self.active = true;
        self.wants_sync = true;
        self.set_events_enabled(true);
        Ok(())
    }

    /// Stop sync and close the socket. Pending updates stay in the replica.
    pub(crate) fn stop(&mut self, now_ms: i64) -> ClientResult<()> {
        self.active = false;
        self.wants_sync = false;
        self.set_events_enabled(false);
        self.next_epoch();
        let mut session = self.session.lock().map_err(lock_error)?;
        let saved = flush_pending_updates(&self.editor, &mut session, crate::platform::unix_ms());
        self.blobs.stop(Some(&mut session));
        let mut sockets = lock(&self.sockets);
        let stopped = session.sign_out_sync(&mut *sockets, &self.url, now_ms);
        sockets.close_all();
        stopped.and(saved)
    }

    /// Count the editor edits and the documents that the server has not acknowledged.
    pub(crate) fn pending(&self) -> ClientResult<usize> {
        let mut session = self.session.lock().map_err(lock_error)?;
        flush_pending_updates(&self.editor, &mut session, crate::platform::unix_ms())?;
        let editor = self.editor.lock().map_err(lock_error)?;
        let queued = session.sync_status().pending_count();
        Ok(queued
            .max(session.pending_push_doc_ids().len())
            .saturating_add(editor.len()))
    }

    /// Collect the counts of local changes of each document, pending blobs, and editor queue
    /// fingerprint for one replica.
    pub(crate) fn collect_write_snapshot(
        &self,
        workspace_id: &str,
        out: &mut affine_desktop::cloud::PendingWriteSnapshot,
    ) -> ClientResult<()> {
        out.pending_count = out.pending_count.saturating_add(self.pending()?);
        let session = self.session.lock().map_err(lock_error)?;
        let editor = self.editor.lock().map_err(lock_error)?;
        for (doc_id, writes) in session.local_write_seqs() {
            out.doc_revisions
                .push((format!("{workspace_id}:{doc_id}"), writes));
        }
        for key in session.unpersisted_blob_keys() {
            out.pending_blobs.push(format!("{workspace_id}:{key}"));
        }
        if !editor.is_empty() {
            let mut h = if out.editor_fingerprint == 0 {
                0xcbf29ce484222325_u64
            } else {
                out.editor_fingerprint
            };
            for (doc_id, update) in editor.iter() {
                for &b in workspace_id
                    .as_bytes()
                    .iter()
                    .chain(doc_id.as_bytes())
                    .chain(update)
                {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x100000001b3);
                }
            }
            out.editor_fingerprint = h.max(1);
        }
        Ok(())
    }

    /// Report the result of the last tick and start the next one unless one still runs.
    /// Return the account error that the replica met in the current epoch.
    #[cfg(test)]
    pub(crate) fn tick(&mut self, now_ms: i64) -> Option<RemoteError> {
        self.tick_sync(&[], now_ms, true)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn sync_progress(&self) -> WorkspaceSyncProgress {
        if !self.active {
            return WorkspaceSyncProgress::Offline;
        }
        let epoch = self.epoch.load(Ordering::Acquire);
        lock(&self.progress)
            .filter(|(sample_epoch, _)| *sample_epoch == epoch)
            .map_or(WorkspaceSyncProgress::Connecting, |(_, progress)| progress)
    }

    pub(crate) fn needs_connection(&self, now_ms: i64) -> bool {
        self.wants_sync
            && (!self.active
                || self.session.try_lock().map_or(true, |session| {
                    matches!(session.sync_status(), WorkspaceSyncStatus::ReconnectScheduled {
                next_attempt_at_ms, ..
            } if now_ms >= next_attempt_at_ms)
                }))
    }

    pub(crate) fn suspicious_credential(&self) -> Option<TokenStamp> {
        if !self.active || !self.auth_signal.load(Ordering::Acquire) {
            return None;
        }
        if let Ok(session) = self.session.try_lock()
            && session
                .document_peer()
                .is_some_and(|peer| peer.state() == PeerSyncState::Ready)
        {
            self.auth_signal.store(false, Ordering::Release);
            return None;
        }
        lock(&self.sockets).opened_stamp
    }

    pub(crate) fn tick_sync(
        &mut self,
        visible: &[String],
        now_ms: i64,
        allow_network: bool,
    ) -> Option<RemoteError> {
        let finished = match self.tick.take() {
            Some(running) if !running.is_finished() => {
                self.tick = Some(running);
                return None;
            }
            Some(finished) => finished.now_or_never(),
            None => None,
        };
        let epoch = self.epoch.load(Ordering::Acquire);
        let error = match finished {
            Some(Ok((ran, Err(ClientError::Remote(error))))) if ran == epoch => Some(error),
            _ => None,
        };
        let status = self
            .active
            .then(|| self.session.try_lock().ok().map(|s| s.sync_status()))
            .flatten();
        let error = error.or(match status {
            Some(WorkspaceSyncStatus::PermissionRevoked) => Some(RemoteError::PermissionRevoked),
            _ => None,
        });
        // A wake after this point is work that the tick may miss: its end wakes the clocks.
        let wake = lock(&self.sockets).wake();
        let started = wake.as_ref().map(SyncWake::generation);
        let events = if allow_network {
            lock(&self.sockets).drain()
        } else {
            Vec::new()
        };
        let (sync, session, editor, active, current) = (
            self.sync.clone(),
            self.session.clone(),
            self.editor.clone(),
            self.active && allow_network,
            self.epoch.clone(),
        );
        let visible = visible.to_vec();
        let needs_projection = Arc::new(AtomicBool::new(false));
        let project = needs_projection.clone();
        let progress = self.progress.clone();
        self.tick = Some(self.runtime.spawn(async move {
            let ticked = sync
                .run_tick(session, move |session, runtime, store, transport, url| {
                    // The session lock is held: a `stop` or `resume` either ran before this
                    // check or waits for this tick.
                    if current.load(Ordering::Acquire) != epoch {
                        return Ok(Vec::new());
                    }
                    let result = (|| {
                        // A page that a window shows stays open, also while its editor still
                        // sends edits.
                        session.set_pinned_open_docs(visible.iter().cloned());
                        for doc_id in &visible {
                            session.touch_open_doc(doc_id);
                        }
                        merge_pending_updates(&editor, session, now_ms)?;
                        let addresses = visible
                            .iter()
                            .filter_map(|id| session.doc_address(id))
                            .collect::<Vec<_>>();
                        session.set_catalog_foreground(&addresses);
                        // A frame that fails keeps the frames after it and the sync tick: the
                        // tick reports the first failure after both.
                        let (mut synced, delivered) =
                            deliver(session, transport, url, events, now_ms);
                        for doc_id in &visible {
                            if !session.is_doc_loaded(doc_id)
                                && !session.is_permanently_deleted(doc_id)
                                && runtime
                                    .block_on(
                                        store.open_or_hydrate_document(session, doc_id, now_ms),
                                    )
                                    .is_ok()
                            {
                                project.store(true, Ordering::Release);
                            }
                        }
                        if active {
                            synced.extend(
                                runtime.block_on(
                                    store.on_sync_tick(session, transport, url, now_ms),
                                )?,
                            );
                        } else {
                            runtime
                                .block_on(store.flush_session_mutations(session, None, now_ms))?;
                        }
                        session.evict_idle_open_docs();
                        if delivered.is_err() && !synced.is_empty() {
                            project.store(true, Ordering::Release);
                        }
                        delivered.map(|()| synced)
                    })();
                    if active {
                        let mut next = session.workspace_sync_progress(&visible);
                        if result.is_err()
                            && matches!(
                                next,
                                Some(
                                    WorkspaceSyncProgress::Synced
                                        | WorkspaceSyncProgress::Syncing { .. }
                                )
                            )
                        {
                            next = Some(WorkspaceSyncProgress::Failed);
                        }
                        let next = next.map(|state| (epoch, state));
                        let mut last = lock(&progress);
                        if *last != next {
                            *last = next;
                            project.store(true, Ordering::Release);
                        }
                    }
                    result
                })
                .await;
            let woken_during = wake
                .as_ref()
                .zip(started)
                .is_some_and(|(wake, started)| wake.generation() != started);
            let more = wakes_after_tick(
                woken_during,
                needs_projection.load(Ordering::Acquire),
                &ticked,
            );
            if let Some(wake) = wake.filter(|_| more) {
                wake.wake();
            }
            (epoch, ticked)
        }));
        error
    }

    /// Advance the blob uploads and downloads while the replica syncs and `sends`; else drop
    /// the running pass. Return an error of the pass that ends the workspace for the account.
    pub(crate) fn tick_blobs(
        shared: &CloudShared,
        key: &Key,
        sends: bool,
        ports: &dyn Fn() -> Box<dyn BlobPort>,
        now_ms: i64,
    ) -> Option<RemoteError> {
        // HTTP can refresh a token or stop its account while polled. Both borrow the replicas.
        let (mut queue, session, waker, local, sends) = {
            let mut replicas = shared.replicas.borrow_mut();
            let replica = replicas.get_mut(key)?;
            let waker = lock(&replica.sockets)
                .wake()
                .map_or_else(|| Waker::noop().clone(), tick_waker);
            (
                std::mem::take(&mut replica.blobs),
                replica.session.clone(),
                waker,
                StoredBlobs {
                    store: replica.store.clone(),
                    runtime: replica.runtime.clone(),
                },
                sends && replica.active,
            )
        };
        let foreground_doc = session.try_lock().ok().and_then(|s| {
            s.foreground_blob_doc()
                .map(str::to_owned)
                .or_else(|| s.pinned_blob_docs().iter().next().cloned())
        });
        let polled = queue.poll_concurrent(
            &session,
            if sends {
                BlobSyncAccess::ReadWrite
            } else {
                BlobSyncAccess::Paused
            },
            foreground_doc.as_deref(),
            || (ports(), Box::new(local.clone())),
            &waker,
            now_ms,
        );
        let mut replicas = shared.replicas.borrow_mut();
        if let Some(replica) = replicas.get_mut(key)
            && Arc::ptr_eq(&session, &replica.session)
            && replica.active
        {
            replica.blobs = queue;
        } else {
            queue.stop(session.lock().ok().as_deref_mut());
        }
        drop(replicas);
        match polled {
            Ok(report) => {
                let report = report?;
                if !report.uploaded.is_empty()
                    || !report.fetched.is_empty()
                    || !report.prefetched.is_empty()
                {
                    waker.wake();
                }
                report.stopped.filter(|error| {
                    matches!(
                        error,
                        RemoteError::PermissionRevoked | RemoteError::AccountDeleted
                    )
                })
            }
            Err(error) => {
                eprintln!("AFFiNE could not sync the files of a cloud workspace: {error:#}");
                None
            }
        }
    }

    /// Wait for the running tick.
    pub(crate) fn settle(&mut self) -> ClientResult<Vec<PeerSyncEvent>> {
        match self.tick.take() {
            Some(running) => {
                self.runtime
                    .block_on(running)
                    .map_err(|error| ClientError::Store(error.to_string()))?
                    .1
            }
            None => Ok(Vec::new()),
        }
    }

    /// Wait for the running tick and write the pending edits to the database.
    pub(crate) fn save(&mut self, now_ms: i64) -> ClientResult<()> {
        let _ = self.settle();
        let mut session = self.session.lock().map_err(lock_error)?;
        merge_pending_updates(&self.editor, &mut session, now_ms)?;
        self.sync.save_local(&mut session, now_ms)
    }

    fn close_store(&self) {
        let (store, reader) = (self.store.clone(), self.reader.clone());
        let _ = self.sync.save_local_with(move |runtime, _| {
            runtime.block_on(async {
                reader.close().await;
                store.close().await;
            });
            Ok(())
        });
    }

    /// Write the pending edits, close the socket, and close the database.
    pub(crate) fn close(mut self, now_ms: i64) -> ClientResult<()> {
        if let Some(task) = self.prefetch_bootstrap.take() {
            task.abort();
        }
        self.next_epoch();
        lock(&self.sockets).close_all();
        let saved = self.save(now_ms);
        self.close_store();
        saved
    }

    /// Drop the edits that the database does not hold yet, close the socket, and close the
    /// database without a write. The caller deletes the database files.
    pub(crate) fn discard(mut self) {
        if let Some(task) = self.prefetch_bootstrap.take() {
            task.abort();
        }
        self.next_epoch();
        let _ = self.settle();
        lock(&self.sockets).close_all();
        lock(&self.editor).clear();
        self.close_store();
    }

    /// Close a replica that no window got: its socket, and its database on the runtime. Await
    /// the returned task before deleting the database files.
    pub(crate) fn abandon(self) -> JoinHandle<()> {
        lock(&self.sockets).close_all();
        let (store, reader) = (self.store.clone(), self.reader.clone());
        self.runtime.spawn(async move {
            reader.close().await;
            store.close().await;
        })
    }

    #[cfg(test)]
    pub(crate) fn epoch(&self) -> Arc<AtomicU64> {
        self.epoch.clone()
    }

    pub(crate) fn store(&self) -> Arc<SqliteWorkspaceStore> {
        self.store.clone()
    }
}

/// Wake the clocks for hydrated documents, applied frames, and work that arrived during a tick.
/// Repeated failures wake the clocks only when the editors have new content to show.
fn wakes_after_tick(
    woken_during: bool,
    needs_projection: bool,
    ticked: &ClientResult<Vec<PeerSyncEvent>>,
) -> bool {
    needs_projection
        || ticked
            .as_ref()
            .is_ok_and(|synced| woken_during || !synced.is_empty())
}

/// Hand the received socket events to the session in their order, the events of each socket
/// as one batch. A frame that fails stops neither the frames after it nor the sync events of the
/// others, and the first failure comes back with them.
fn deliver(
    session: &mut WorkspaceSession,
    host: &mut dyn HostBridge,
    url: &str,
    events: Vec<(affine_client::WsHandle, SocketEvent)>,
    now_ms: i64,
) -> (Vec<PeerSyncEvent>, ClientResult<()>) {
    let mut synced = Vec::new();
    let mut first_error = Ok(());
    let mut events = events.into_iter().peekable();
    while let Some((handle, event)) = events.next() {
        let mut batch = vec![ws_event(event)];
        while let Some((_, event)) = events.next_if(|(next, _)| *next == handle) {
            batch.push(ws_event(event));
        }
        let (delivered, result) = session.on_ws_events_for(host, handle, url, batch, now_ms);
        synced.extend(delivered);
        if first_error.is_ok() {
            first_error = result;
        }
    }
    (synced, first_error)
}

fn ws_event(event: SocketEvent) -> WsEvent {
    match event {
        SocketEvent::Opened => WsEvent::Open,
        SocketEvent::Text(frame) => WsEvent::Text(frame),
        SocketEvent::Binary(frame) => WsEvent::Binary(frame),
        SocketEvent::Closed(reason) => WsEvent::Closed(reason),
    }
}

#[cfg(test)]
mod tests {
    use affine_client::ClientError;
    use affine_store::PeerSyncEvent;

    use super::wakes_after_tick;

    #[test]
    fn only_a_tick_with_applied_events_or_new_work_wakes_the_clocks_again() {
        let failed = || Err(ClientError::Store("disk full".into()));
        // (case, woken during the tick, applied before a failed frame, tick result, wakes)
        for (case, woken, partial, ticked, wakes) in [
            ("idle", false, false, Ok(Vec::new()), false),
            (
                "applied events",
                false,
                false,
                Ok(vec![PeerSyncEvent::Ready]),
                true,
            ),
            ("work during the tick", true, false, Ok(Vec::new()), true),
            ("failed", false, false, failed(), false),
            (
                "failed with work during the tick",
                true,
                false,
                failed(),
                false,
            ),
            (
                "a frame failed after others applied",
                false,
                true,
                failed(),
                true,
            ),
        ] {
            assert_eq!(wakes_after_tick(woken, partial, &ticked), wakes, "{case}");
        }
    }
}

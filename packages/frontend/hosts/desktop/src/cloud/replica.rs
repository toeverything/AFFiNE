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
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use affine_client::{
    ClientError, ClientResult, HostBridge, HostKind, SqliteSyncHost, SqliteWorkspaceStore,
    WorkspaceSession, WorkspaceSyncStatus,
    auth::TokenStamp,
    doc_sync::{SyncWake, WsEvent},
    remote::{OpaqueEventLink, OpaqueLinkGuard, RemoteError},
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::doc_store::{PendingUpdates, merge_pending_updates};
use affine_store::{
    AccountScope, PeerSyncEvent, PeerSyncState, blob::compute_sha256_hex,
    sqlite::sanitize_peer_name,
};
use futures::FutureExt as _;
use tokio::{runtime::Handle, task::JoinHandle};

use super::{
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

/// A tick result and the sync epoch that started the tick.
type Tick = JoinHandle<(u64, ClientResult<Vec<PeerSyncEvent>>)>;

pub(crate) struct Replica {
    pub session: Arc<Mutex<WorkspaceSession>>,
    pub editor: PendingUpdates,
    store: Arc<SqliteWorkspaceStore>,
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
    /// The tick that runs on the runtime.
    tick: Option<Tick>,
    /// The custom event link of the peer: on while the replica syncs, closed with the replica,
    /// also while a window still holds the session.
    events: Option<OpaqueLinkGuard>,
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
        let (store, session) = task
            .await
            .map_err(|error| ClientError::Store(error.to_string()))??;
        let store = store.claim();
        let sockets = Arc::new(Mutex::new(sockets));
        let url = socket_url(&scope.origin);
        let bridge: Arc<Mutex<dyn HostBridge + Send>> = sockets.clone();
        let sync = SqliteSyncHost::new(store.clone(), bridge, url.clone(), runtime.clone());
        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            editor: PendingUpdates::default(),
            store,
            sync,
            sockets,
            url,
            runtime,
            active: false,
            wants_sync: false,
            auth_signal,
            epoch: Arc::default(),
            tick: None,
            events: guard,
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
        let mut sockets = lock(&self.sockets);
        let stopped = session.sign_out_sync(&mut *sockets, &self.url, now_ms);
        sockets.close_all();
        stopped
    }

    /// Count the editor edits and the documents that the server has not acknowledged.
    pub(crate) fn pending(&self) -> ClientResult<usize> {
        let session = self.session.lock().map_err(lock_error)?;
        let editor = self.editor.lock().map_err(lock_error)?;
        let queued = match session.sync_status() {
            WorkspaceSyncStatus::Syncing { pending_updates }
            | WorkspaceSyncStatus::ReconnectScheduled {
                pending_updates, ..
            } => pending_updates,
            _ => 0,
        };
        Ok(queued
            .max(session.pending_push_doc_ids().len())
            .saturating_add(editor.len()))
    }

    /// Collect monotonic doc revisions, pending blobs, and editor queue fingerprint for one replica.
    pub(crate) fn collect_write_snapshot(
        &self,
        workspace_id: &str,
        out: &mut affine_desktop::cloud::PendingWriteSnapshot,
    ) -> ClientResult<()> {
        out.pending_count = out.pending_count.saturating_add(self.pending()?);
        let session = self.session.lock().map_err(lock_error)?;
        let editor = self.editor.lock().map_err(lock_error)?;
        for (doc_id, rev) in session.open_doc_revisions() {
            out.doc_revisions
                .push((format!("{workspace_id}:{doc_id}"), rev));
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
        self.tick_sync(now_ms, true)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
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

    pub(crate) fn tick_sync(&mut self, now_ms: i64, allow_network: bool) -> Option<RemoteError> {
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
        // A frame failed while the batch applied others: the shell projects them at once.
        let applied_before_failure = Arc::new(AtomicBool::new(false));
        let partial = applied_before_failure.clone();
        self.tick = Some(self.runtime.spawn(async move {
            let ticked = sync
                .run_tick(session, move |session, runtime, store, transport, url| {
                    // The session lock is held: a `stop` or `resume` either ran before this
                    // check or waits for this tick.
                    if current.load(Ordering::Acquire) != epoch {
                        return Ok(Vec::new());
                    }
                    merge_pending_updates(&editor, session, now_ms)?;
                    // A frame that fails keeps the frames after it and the sync tick: the
                    // tick reports the first failure after both.
                    let (mut synced, delivered) = deliver(session, transport, url, events, now_ms);
                    if active {
                        synced.extend(
                            runtime
                                .block_on(store.on_sync_tick(session, transport, url, now_ms))?,
                        );
                    } else {
                        runtime.block_on(store.flush_session_mutations(session, None, now_ms))?;
                    }
                    partial.store(delivered.is_err() && !synced.is_empty(), Ordering::Release);
                    delivered.map(|()| synced)
                })
                .await;
            let woken_during = wake
                .as_ref()
                .zip(started)
                .is_some_and(|(wake, started)| wake.generation() != started);
            let more = wakes_after_tick(
                woken_during,
                applied_before_failure.load(Ordering::Acquire),
                &ticked,
            );
            if let Some(wake) = wake.filter(|_| more) {
                wake.wake();
            }
            (epoch, ticked)
        }));
        error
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
        let store = self.store.clone();
        let _ = self.sync.save_local_with(move |runtime, _| {
            runtime.block_on(store.close());
            Ok(())
        });
    }

    /// Write the pending edits, close the socket, and close the database.
    pub(crate) fn close(mut self, now_ms: i64) -> ClientResult<()> {
        self.next_epoch();
        lock(&self.sockets).close_all();
        let saved = self.save(now_ms);
        self.close_store();
        saved
    }

    /// Drop the edits that the database does not hold yet, close the socket, and close the
    /// database without a write. The caller deletes the database files.
    pub(crate) fn discard(mut self) {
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
        let store = self.store.clone();
        self.runtime.spawn(async move { store.close().await })
    }

    #[cfg(test)]
    pub(crate) fn epoch(&self) -> Arc<AtomicU64> {
        self.epoch.clone()
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> Arc<SqliteWorkspaceStore> {
        self.store.clone()
    }
}

/// Whether a tick that ended wakes the clocks for the next one: applied frames wait for the
/// projection of the shell, and a wake during the tick is work for the next one. A tick that
/// failed wakes them only for the frames that it applied before a frame failed, so a failure
/// that lasts never ticks at once again.
fn wakes_after_tick(
    woken_during: bool,
    applied_before_failure: bool,
    ticked: &ClientResult<Vec<PeerSyncEvent>>,
) -> bool {
    match ticked {
        Ok(synced) => woken_during || !synced.is_empty(),
        Err(_) => applied_before_failure,
    }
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

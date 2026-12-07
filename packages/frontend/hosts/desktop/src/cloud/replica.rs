//! The SQLite replica of one cloud workspace of one account.
//!
//! The replica database is `<data>/workspaces/workspace/<account>/<id>.db`. `<account>` is the
//! sanitized origin and a digest of the user ID ([`account_dir`]), so two accounts never share
//! a database, also for a workspace that both can open. The shell and the replica share the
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
        atomic::{AtomicU64, Ordering},
    },
};

use affine_client::{
    ClientError, ClientResult, HostBridge, HostKind, SqliteSyncHost, SqliteWorkspaceStore,
    WorkspaceSession, WorkspaceSyncStatus, remote::RemoteError,
};
use affine_compat_v027::peer::LegacyDocumentPeer;
use affine_desktop::doc_store::{PendingUpdates, merge_pending_updates};
use affine_store::{
    AccountScope, PeerSyncEvent, blob::compute_sha256_hex, sqlite::sanitize_peer_name,
};
use futures::FutureExt as _;
use tokio::{runtime::Handle, task::JoinHandle};

use super::{
    sockets::SocketHost,
    transport::{SocketEvent, socket_url},
};

/// The directory name of the replicas of one account: the sanitized origin and the first 16
/// hex digits of the SHA-256 of the user ID.
pub(crate) fn account_dir(scope: &AccountScope) -> String {
    let user = compute_sha256_hex(scope.user_id.as_bytes());
    format!(
        "{}-{}",
        sanitize_peer_name(scope.origin.as_str()),
        &user[..16]
    )
}

/// The directory of the replicas of one account.
pub(crate) fn account_path(data_dir: &Path, scope: &AccountScope) -> PathBuf {
    data_dir
        .join("workspaces")
        .join("workspace")
        .join(account_dir(scope))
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
    /// The sync epoch. `resume` and `stop` start a new one.
    epoch: Arc<AtomicU64>,
    /// The tick that runs on the runtime.
    tick: Option<Tick>,
}

fn lock_error<T>(_: T) -> ClientError {
    ClientError::Store("Cannot read the workspace replica".into())
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl Replica {
    /// Open the replica on the runtime, load its session, and bind its document peer.
    pub(crate) async fn open(
        data_dir: std::path::PathBuf,
        scope: AccountScope,
        workspace_id: String,
        sockets: SocketHost,
        runtime: Handle,
        now_ms: i64,
    ) -> ClientResult<Self> {
        let client_id = blocksuite_playground_doc::try_random_client_id()
            .map_err(|error| ClientError::Store(format!("making a client ID: {error}")))?;
        let task = {
            let scope = scope.clone();
            runtime.spawn(async move {
                let server = sanitize_peer_name(scope.origin.as_str());
                let store = SqliteWorkspaceStore::open(
                    &data_dir,
                    "workspace",
                    &account_dir(&scope),
                    &workspace_id,
                )
                .await?;
                let mut session = store
                    .load_workspace_session(
                        &scope.user_id,
                        client_id,
                        HostKind::Native,
                        &server,
                        scope.origin.as_str(),
                        now_ms,
                    )
                    .await?;
                LegacyDocumentPeer::bind_workspace(&mut session)?;
                Ok::<_, ClientError>((store, session))
            })
        };
        let (store, session) = task
            .await
            .map_err(|error| ClientError::Store(error.to_string()))??;
        let store = Arc::new(store);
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
            epoch: Arc::default(),
            tick: None,
        })
    }

    /// Start a new sync epoch. A tick of an earlier epoch does nothing and reports nothing.
    fn next_epoch(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Install the access token and connect the document peer.
    pub(crate) fn resume(&mut self, token: Option<String>, now_ms: i64) -> ClientResult<()> {
        self.next_epoch();
        let mut session = self.session.lock().map_err(lock_error)?;
        let mut sockets = lock(&self.sockets);
        session.refresh_sync_credentials(&mut *sockets, &self.url, token, now_ms)?;
        session.connect_sync(&mut *sockets, &self.url, now_ms)?;
        self.active = true;
        Ok(())
    }

    /// Stop sync and close the socket. Pending updates stay in the replica.
    pub(crate) fn stop(&mut self, now_ms: i64) -> ClientResult<()> {
        self.active = false;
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

    /// Report the result of the last tick and start the next one unless one still runs.
    /// Return the account error that the replica met in the current epoch.
    pub(crate) fn tick(&mut self, now_ms: i64) -> Option<RemoteError> {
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
            Some(WorkspaceSyncStatus::AuthRequired) => Some(RemoteError::SessionExpired),
            Some(WorkspaceSyncStatus::PermissionRevoked) => Some(RemoteError::PermissionRevoked),
            _ => None,
        });
        let events = lock(&self.sockets).drain();
        let (sync, session, editor, active, current) = (
            self.sync.clone(),
            self.session.clone(),
            self.editor.clone(),
            self.active,
            self.epoch.clone(),
        );
        self.tick = Some(self.runtime.spawn(async move {
            let ticked = sync
                .run_tick(session, move |session, runtime, store, transport, url| {
                    // The session lock is held: a `stop` or `resume` either ran before this
                    // check or waits for this tick.
                    if current.load(Ordering::Acquire) != epoch {
                        return Ok(Vec::new());
                    }
                    merge_pending_updates(&editor, session, now_ms)?;
                    let mut synced = deliver(session, transport, url, events, now_ms)?;
                    if active {
                        synced.extend(
                            runtime
                                .block_on(store.on_sync_tick(session, transport, url, now_ms))?,
                        );
                    } else {
                        runtime.block_on(store.flush_session_mutations(session, None, now_ms))?;
                    }
                    Ok(synced)
                })
                .await;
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

    #[cfg(test)]
    pub(crate) fn epoch(&self) -> Arc<AtomicU64> {
        self.epoch.clone()
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> Arc<SqliteWorkspaceStore> {
        self.store.clone()
    }
}

/// Hand the received socket events to the session in their order.
fn deliver(
    session: &mut WorkspaceSession,
    host: &mut dyn HostBridge,
    url: &str,
    events: Vec<(affine_client::WsHandle, SocketEvent)>,
    now_ms: i64,
) -> ClientResult<Vec<PeerSyncEvent>> {
    let mut synced = Vec::new();
    for (handle, event) in events {
        synced.extend(match event {
            SocketEvent::Opened => session.on_ws_open_for(host, handle, url, now_ms)?,
            SocketEvent::Text(frame) => {
                session.on_ws_text_for(host, handle, url, &frame, now_ms)?
            }
            SocketEvent::Binary(frame) => {
                session.on_ws_binary_for(host, handle, url, &frame, now_ms)?
            }
            SocketEvent::Closed(reason) => {
                session.on_ws_error_for(host, handle, url, &reason, now_ms)?
            }
        });
    }
    Ok(synced)
}

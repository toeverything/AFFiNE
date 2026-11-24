//! The `DesktopCloudHost` of each native window: account effects on the replicas, the replica
//! ticks, and the browser sign-in.
//!
//! The windows of one process share [`CloudShared`]: one replica, so one SQLite writer, for
//! each account workspace, and one access token for each account. Windows that open the same
//! account workspace at once wait for one open.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use affine_client::{
    ClientError, ClientResult, WorkspaceSyncProgress,
    auth::{AuthEffect, CredentialVault, NativeCredential, NativeRefresh, TokenStamp, VaultError},
    doc_sync::SyncWake,
    enable_cloud::SourceFuture,
    remote::{BlobPort, OpaqueEventHub, RemoteError},
    search::BlockSearchHit,
};
use affine_compat_v027::sync::is_reserved_event;
use affine_desktop::cloud::{
    AccountScope, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
    cloud_shell_workspace_id, web_replica::web_cloud_bucket,
};
use futures::channel::oneshot;
use tokio::runtime::Handle;

use super::{
    NativeCloud,
    refresh::{NativeAuth, REFRESH_WINDOW_MS},
    replica::{Replica, account_path},
    sockets::SocketHost,
    transport::ByteSocket,
};
use crate::{platform::unix_ms, search::BlockSearchService};

pub(super) type Key = (AccountScope, String);

/// The cloud state that every window of the process shares.
pub struct CloudShared {
    pub(crate) data_dir: PathBuf,
    pub(crate) runtime: Handle,
    pub(crate) sockets: Arc<dyn ByteSocket>,
    pub(crate) installation_id: String,
    pub(super) auth: NativeAuth,
    /// Each window's coordinator takes the confirmed result once.
    terminal: RefCell<BTreeMap<AccountScope, (TokenStamp, RemoteError)>>,
    /// Open the authorization page in the system browser.
    pub(crate) open_url: Rc<dyn Fn(&str)>,
    pub(crate) replicas: RefCell<BTreeMap<Key, Replica>>,
    /// The workspaces that a window opens now, with the windows that wait for the same open.
    pub(crate) opening: RefCell<BTreeMap<Key, Vec<oneshot::Sender<()>>>>,
    /// How many times each account dropped its replicas. An open that started before a drop
    /// drops its replica too.
    discards: RefCell<BTreeMap<AccountScope, u64>>,
    /// The replica that each window shows, with the documents in its panes and its peek.
    shown: RefCell<BTreeMap<u64, (Key, Vec<String>)>>,
    /// Block search of the replicas. Each index file is beside its replica database.
    search: BlockSearchService,
    /// The custom events of the connections of every replica.
    pub(crate) opaque_events: OpaqueEventHub,
    /// Frames, editor edits, and ticks with work for the next one wake the window clocks.
    pub(crate) wake: SyncWake,
}

impl CloudShared {
    pub(super) fn new(
        data_dir: PathBuf,
        runtime: Handle,
        sockets: Arc<dyn ByteSocket>,
        installation_id: String,
        open_url: Rc<dyn Fn(&str)>,
        auth: NativeAuth,
    ) -> Self {
        Self {
            search: BlockSearchService::new(runtime.clone()),
            data_dir,
            runtime,
            sockets,
            installation_id,
            auth,
            terminal: RefCell::default(),
            open_url,
            replicas: RefCell::default(),
            opening: RefCell::default(),
            discards: RefCell::default(),
            shown: RefCell::default(),
            opaque_events: OpaqueEventHub::new(is_reserved_event),
            wake: SyncWake::default(),
        }
    }

    fn discards_of(&self, scope: &AccountScope) -> u64 {
        self.discards.borrow().get(scope).copied().unwrap_or(0)
    }

    /// Write the edits of every replica to its database. Report the first failure.
    pub fn save(&self) -> ClientResult<()> {
        let now_ms = unix_ms();
        let mut result = Ok(());
        for replica in self.replicas.borrow_mut().values_mut() {
            let saved = replica.save(now_ms);
            if result.is_ok() {
                result = saved;
            }
        }
        result
    }

    /// Drop the replicas of `scope` with the edits that they did not push, and delete their
    /// databases, also the ones that no window opened in this process.
    fn discard_account(&self, scope: &AccountScope) -> ClientResult<()> {
        *self.discards.borrow_mut().entry(scope.clone()).or_default() += 1;
        let keys: Vec<_> = self
            .replicas
            .borrow()
            .keys()
            .filter(|(account, _)| account == scope)
            .cloned()
            .collect();
        for key in keys {
            if let Some(replica) = self.replicas.borrow_mut().remove(&key) {
                replica.discard();
            }
        }
        // The index holds the text of the pages. Its workers stop before the directory goes.
        self.search
            .discard_dir(&account_path(&self.data_dir, scope));
        match std::fs::remove_dir_all(account_path(&self.data_dir, scope)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(ClientError::Store(
                format!("Cannot delete the workspaces of the account: {error}"),
            )),
            _ => Ok(()),
        }
    }

    fn close(&self, key: &Key) -> ClientResult<()> {
        let replica = self.replicas.borrow_mut().remove(key);
        match replica {
            Some(replica) => replica.close(unix_ms()),
            None => Ok(()),
        }
    }

    /// Write the edits of every replica and close their sockets and databases.
    pub fn close_all(&self) -> ClientResult<()> {
        self.auth.cancel_refreshes();
        self.search.shut_down();
        let replicas = std::mem::take(&mut *self.replicas.borrow_mut());
        let now_ms = unix_ms();
        // Close every replica, and report the first failure.
        let mut result = Ok(());
        for replica in replicas.into_values() {
            let closed = replica.close(now_ms);
            if result.is_ok() {
                result = closed;
            }
        }
        result
    }

    fn each(
        &self,
        scope: &AccountScope,
        workspace: Option<&str>,
        mut act: impl FnMut(&mut Replica) -> ClientResult<()>,
    ) -> ClientResult<()> {
        let mut result = Ok(());
        for ((account, id), replica) in self.replicas.borrow_mut().iter_mut() {
            if account == scope && workspace.is_none_or(|wanted| wanted == id) {
                let applied = act(replica);
                if result.is_ok() {
                    result = applied;
                }
            }
        }
        result
    }

    pub(super) fn account_epoch(&self, scope: &AccountScope) -> Option<u64> {
        self.auth
            .token(scope)
            .map(|token| token.stamp.session_epoch)
            .or_else(|| {
                self.terminal
                    .borrow()
                    .get(scope)
                    .map(|(stamp, _)| stamp.session_epoch)
            })
    }

    pub(super) fn confirmed_failure(
        &self,
        scope: &AccountScope,
        epoch: Option<u64>,
        failure: &RemoteError,
    ) -> bool {
        self.terminal
            .borrow()
            .get(scope)
            .is_some_and(|(stamp, error)| Some(stamp.session_epoch) == epoch && error == failure)
    }

    fn connection_allowed(
        &self,
        scope: &AccountScope,
        token: &NativeCredential,
        now_ms: i64,
    ) -> bool {
        !token.expires_within(now_ms, REFRESH_WINDOW_MS)
            || (self.auth.backing_off(scope, now_ms) && !token.expires_within(now_ms, 0))
    }

    pub(super) fn publish_token(
        &self,
        scope: &AccountScope,
        token: &NativeCredential,
        now_ms: i64,
    ) {
        if let Err(error) = self.each(scope, None, |replica| {
            if replica.wants_sync {
                replica.resume(Some(token.access_token.clone()), Some(token.stamp), now_ms)?;
            }
            Ok(())
        }) {
            eprintln!("AFFiNE could not resume a cloud workspace: {error:#}");
        }
    }

    pub(super) fn stop_account(
        &self,
        scope: &AccountScope,
        observed: TokenStamp,
        error: RemoteError,
        now_ms: i64,
    ) {
        self.auth.remove(scope);
        if let Err(stop_error) = self.each(scope, None, |replica| replica.stop(now_ms)) {
            eprintln!("AFFiNE could not stop a cloud workspace: {stop_error:#}");
        }
        self.terminal
            .borrow_mut()
            .insert(scope.clone(), (observed, error));
    }

    /// The replicas that `sends` lets send in this tick.
    fn sending_replicas(&self, sends: &dyn Fn(&AccountScope, &str) -> bool) -> BTreeSet<Key> {
        self.replicas
            .borrow()
            .keys()
            .filter(|(scope, id)| sends(scope, id))
            .cloned()
            .collect()
    }

    /// Refresh the credentials and the sockets of the replicas in `sending` only, so an account
    /// that may not send makes no refresh request and no reconnect.
    fn refresh_sockets(self: &Rc<Self>, sending: &BTreeSet<Key>, now_ms: i64) {
        self.auth.settle_flights();
        let mut stale = BTreeMap::new();
        let mut checks = BTreeMap::new();
        for (key, replica) in self.replicas.borrow().iter() {
            if !sending.contains(key) {
                continue;
            }
            let scope = &key.0;
            let Some(token) = self.auth.token(scope) else {
                continue;
            };
            if let Some(observed) = replica.suspicious_credential()
                && observed != token.stamp
            {
                stale.insert(scope.clone(), token);
            } else if replica.needs_connection(now_ms)
                && !self.connection_allowed(scope, &token, now_ms)
            {
                checks.insert(
                    scope.clone(),
                    (
                        token.stamp,
                        NativeRefresh::BeforeExpiry {
                            now_ms,
                            window_ms: REFRESH_WINDOW_MS,
                        },
                    ),
                );
            } else if let Some(observed) = replica.suspicious_credential() {
                checks
                    .entry(scope.clone())
                    .or_insert((observed, NativeRefresh::Rejected));
            }
        }
        for (scope, token) in stale {
            checks.remove(&scope);
            self.publish_token(&scope, &token, now_ms);
        }
        for (scope, (stamp, reason)) in checks {
            self.start_refresh(&scope, stamp, now_ms, reason, true);
        }
    }

    /// Flush pending edits of the open replica for `shell_id` to SQLite, then return its
    /// database path and workspace ID.
    fn flush_replica_of_shell(&self, shell_id: &str) -> Option<(PathBuf, String)> {
        let mut replicas = self.replicas.borrow_mut();
        let ((scope, id), replica) = replicas
            .iter_mut()
            .find(|((scope, id), _)| cloud_shell_workspace_id(scope, id) == shell_id)?;
        if let Err(error) = replica.save(unix_ms()) {
            eprintln!("AFFiNE could not flush a cloud workspace before search: {error:#}");
        }
        let db = account_path(&self.data_dir, scope).join(format!("{id}.db"));
        Some((db, id.clone()))
    }

    /// Search the blocks of the open replica that a shell shows as workspace `shell_id`.
    pub(crate) fn search_blocks(
        &self,
        shell_id: &str,
        window: u64,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        let (db, id) = self.flush_replica_of_shell(shell_id)?;
        Some(self.search.search(&db, &id, window, query))
    }
}

impl NativeCloud {
    /// Search the blocks of the open replica that a shell shows as workspace `shell_id`.
    pub(crate) fn search_blocks(
        &self,
        shell_id: &str,
        window: u64,
        query: String,
    ) -> Option<oneshot::Receiver<ClientResult<Vec<BlockSearchHit>>>> {
        self.shared.search_blocks(shell_id, window, query)
    }

    /// Window `window` left the workspace that it searched.
    pub(crate) fn release_block_search(&self, window: u64) {
        self.shared.search.release_window(window);
    }
}

/// Delete the database and index files of one replica, and its account directory once it is
/// empty.
fn remove_replica_files(shared: &CloudShared, scope: &AccountScope, id: &str) -> ClientResult<()> {
    let account = account_path(&shared.data_dir, scope);
    shared.search.discard(&account.join(format!("{id}.db")));
    for suffix in ["db", "db-wal", "db-shm"] {
        match std::fs::remove_file(account.join(format!("{id}.{suffix}"))) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(ClientError::Store(format!(
                    "Cannot delete the workspace of the account: {error}"
                )));
            }
            _ => {}
        }
    }
    // Another workspace of the account that opens now keeps the directory.
    let _ = std::fs::remove_dir(account);
    Ok(())
}

/// Wake the windows that wait for the open of `key` when the open ends.
struct ReleaseWaiters<'a> {
    shared: &'a CloudShared,
    key: &'a Key,
}

impl Drop for ReleaseWaiters<'_> {
    fn drop(&mut self) {
        let waiters = self.shared.opening.borrow_mut().remove(self.key);
        for done in waiters.unwrap_or_default() {
            let _ = done.send(());
        }
    }
}

/// Makes the blob port of a replica pass.
pub(crate) type BlobPorts = Rc<dyn Fn() -> Box<dyn BlobPort>>;

pub struct NativeCloudHost(
    pub(crate) Rc<CloudShared>,
    BTreeMap<AccountScope, TokenStamp>,
    /// The ports of the blob sync. Only the host of the replica clock has them.
    Option<BlobPorts>,
    /// The key of this host in [`CloudShared::shown`].
    u64,
);

impl Drop for NativeCloudHost {
    fn drop(&mut self) {
        self.0.shown.borrow_mut().remove(&self.3);
    }
}

impl NativeCloudHost {
    pub(super) fn new(shared: Rc<CloudShared>) -> Self {
        static NEXT_HOST: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
        Self(shared, BTreeMap::new(), None, id)
    }

    /// Sync the blobs of the replicas that this host ticks through `ports`.
    pub(super) fn with_blob_ports(mut self, ports: BlobPorts) -> Self {
        self.2 = Some(ports);
        self
    }
}

impl DesktopCloudHost for NativeCloudHost {
    fn tick_web_workspace(
        &mut self,
        visible: Option<(&AccountScope, &str, &[String])>,
        sends: &dyn Fn(&AccountScope, &str) -> bool,
        now_ms: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        let shared = &self.0;
        let sending = shared.sending_replicas(sends);
        shared.refresh_sockets(&sending, now_ms);
        let mut errors = Vec::new();
        for (scope, (stamp, error)) in shared.terminal.borrow().iter() {
            if self.1.insert(scope.clone(), *stamp) != Some(*stamp) {
                errors.push((scope.clone(), None, error.clone()));
            }
        }
        // Each replica gets the documents of every window, so the tick of one window never closes
        // a page of another one.
        let shown_docs = {
            let mut shown = shared.shown.borrow_mut();
            match visible {
                Some((scope, id, docs)) => {
                    let key = (scope.clone(), id.to_owned());
                    shown.insert(self.3, (key, docs.to_vec()));
                }
                None => {
                    shown.remove(&self.3);
                }
            }
            let mut docs = BTreeMap::<Key, Vec<String>>::new();
            for (key, visible) in shown.values() {
                let docs = docs.entry(key.clone()).or_default();
                for doc in visible {
                    if !docs.contains(doc) {
                        docs.push(doc.clone());
                    }
                }
            }
            docs
        };
        let mut blob_ticks = Vec::new();
        for (key, replica) in shared.replicas.borrow_mut().iter_mut() {
            let (scope, id) = key;
            let mut allow_network = sending.contains(key);
            // A window that may not send leaves a syncing replica to the windows that may: a
            // tick of its own would hold their ticks back. Their ticks merge its edits too.
            if !allow_network && replica.is_active() {
                continue;
            }
            if allow_network
                && replica.needs_connection(now_ms)
                && let Some(token) = shared.auth.token(scope)
            {
                allow_network = shared.connection_allowed(scope, &token, now_ms);
                if allow_network
                    && !replica.is_active()
                    && let Err(error) =
                        replica.resume(Some(token.access_token), Some(token.stamp), now_ms)
                {
                    eprintln!("AFFiNE could not resume a cloud workspace: {error:#}");
                }
            }
            let docs = shown_docs.get(key).map_or(&[][..], Vec::as_slice);
            if let Some(error) = replica.tick_sync(docs, now_ms, allow_network) {
                allow_network = false;
                if error != RemoteError::SessionExpired {
                    errors.push((scope.clone(), Some(id.clone()), error));
                }
            }
            if self.2.is_some() {
                blob_ticks.push((key.clone(), allow_network));
            }
        }
        if let Some(ports) = &self.2 {
            for (key, sends) in blob_ticks {
                if let Some(error) =
                    Replica::tick_blobs(shared, &key, sends, ports.as_ref(), now_ms)
                {
                    errors.push((key.0, Some(key.1), error));
                }
            }
        }
        errors
    }

    fn visit_workspace_sync_progress(
        &self,
        visit: &mut dyn FnMut(&AccountScope, &str, WorkspaceSyncProgress),
    ) {
        for ((scope, id), replica) in self.0.replicas.borrow().iter() {
            visit(scope, id, replica.sync_progress());
        }
    }

    fn close_web_workspace(&mut self, scope: &AccountScope, id: &str) {
        if let Err(error) = self.0.close(&(scope.clone(), id.to_owned())) {
            eprintln!("AFFiNE could not close a cloud workspace: {error:#}");
        }
    }

    fn apply_account_effect(&mut self, effect: AuthEffect, now_ms: i64) -> SourceFuture<'_, ()> {
        let shared = self.0.clone();
        Box::pin(async move {
            match effect {
                AuthEffect::ResumeSync {
                    scope,
                    access_token,
                } => {
                    let Some(access_token) = access_token else {
                        return Ok(());
                    };
                    let (token, changed) = shared.install_session(&scope, &access_token).await?;
                    if changed {
                        shared.terminal.borrow_mut().remove(&scope);
                    }
                    shared.each(&scope, None, |replica| {
                        if !changed && replica.wants_sync {
                            return Ok(());
                        }
                        if shared.connection_allowed(&scope, &token, now_ms) || replica.is_active()
                        {
                            replica.resume(
                                Some(token.access_token.clone()),
                                Some(token.stamp),
                                now_ms,
                            )
                        } else {
                            replica.wants_sync = true;
                            Ok(())
                        }
                    })
                }
                AuthEffect::StopSync {
                    scope,
                    workspace_id,
                }
                | AuthEffect::Seal {
                    scope,
                    workspace_id,
                } => {
                    // An account that stops as a whole sends no more requests with its token.
                    if workspace_id.is_none() {
                        shared.auth.remove(&scope);
                        if matches!(
                            shared.vault().load(&scope).await,
                            Err(VaultError::NotFound | VaultError::Revoked)
                        ) {
                            shared.terminal.borrow_mut().remove(&scope);
                        }
                    }
                    shared.each(&scope, workspace_id.as_deref(), |replica| {
                        replica.stop(now_ms)
                    })
                }
                AuthEffect::DiscardUnsynced { scope } => {
                    // A later sign-in downloads the workspaces again from the server.
                    shared.auth.remove(&scope);
                    shared.terminal.borrow_mut().remove(&scope);
                    shared.discard_account(&scope)
                }
                AuthEffect::SaveLocalCopy { .. } => Err(ClientError::Host(
                    "Saving a local copy at sign-out is not available yet.".into(),
                )),
            }
        })
    }

    fn pending_changes<'a>(&'a mut self, scope: &'a AccountScope) -> SourceFuture<'a, usize> {
        Box::pin(async move {
            let mut total = 0usize;
            self.0.each(scope, None, |replica| {
                total = total.saturating_add(replica.pending()?);
                Ok(())
            })?;
            Ok(total)
        })
    }

    fn pending_write_snapshot<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> SourceFuture<'a, affine_desktop::cloud::PendingWriteSnapshot> {
        Box::pin(async move {
            let mut snap = affine_desktop::cloud::PendingWriteSnapshot::default();
            for ((account, ws_id), replica) in self.0.replicas.borrow().iter() {
                if account == scope {
                    replica.collect_write_snapshot(ws_id, &mut snap)?;
                }
            }
            Ok(snap)
        })
    }

    fn open_workspace<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        id: &'a str,
    ) -> SourceFuture<'a, DesktopCloudWorkspace> {
        let shared = self.0.clone();
        Box::pin(async move {
            let key = (scope.clone(), id.to_owned());
            let waiting = if shared.replicas.borrow().contains_key(&key) {
                None
            } else if let Some(waiters) = shared.opening.borrow_mut().get_mut(&key) {
                let (done, wait) = oneshot::channel();
                waiters.push(done);
                Some(wait)
            } else {
                shared.opening.borrow_mut().insert(key.clone(), Vec::new());
                None
            };
            if let Some(wait) = waiting {
                let _ = wait.await;
            } else if !shared.replicas.borrow().contains_key(&key) {
                // The waiting windows take the replica, or fail as this open did, also when
                // the window that opens drops the open.
                let _release = ReleaseWaiters {
                    shared: &shared,
                    key: &key,
                };
                let now_ms = (shared.auth.clock)();
                let discards = shared.discards_of(scope);
                let opened = async {
                    let wake = shared.wake.clone();
                    let events = shared
                        .opaque_events
                        .link(scope, id)
                        .with_outbound_wake(move |_| wake.wake());
                    let mut replica = Replica::open(
                        shared.data_dir.clone(),
                        scope.clone(),
                        id.to_owned(),
                        SocketHost::new(shared.sockets.clone(), shared.installation_id.clone())
                            .waking(shared.wake.clone()),
                        Some(events),
                        shared.runtime.clone(),
                        now_ms,
                    )
                    .await?;
                    // The account dropped its replicas during the open: drop this one too, with
                    // the database that the open created.
                    if shared.discards_of(scope) != discards {
                        let _ = replica.abandon().await;
                        remove_replica_files(&shared, scope, id)?;
                        return Err(ClientError::Store(
                            "The account dropped its workspaces while this one opened.".into(),
                        ));
                    }
                    if let Some(token) = shared.auth.token(scope) {
                        replica.wants_sync = true;
                        if shared.connection_allowed(scope, &token, now_ms) {
                            replica.resume(Some(token.access_token), Some(token.stamp), now_ms)?;
                        }
                    }
                    Ok::<_, ClientError>(replica)
                }
                .await;
                shared.replicas.borrow_mut().insert(key.clone(), opened?);
            }
            let replicas = shared.replicas.borrow();
            let replica = replicas
                .get(&key)
                .ok_or_else(|| ClientError::Store("Cannot open the workspace replica".into()))?;
            let bucket = {
                let session = replica
                    .session
                    .lock()
                    .map_err(|_| ClientError::Store("Cannot read the workspace replica".into()))?;
                web_cloud_bucket(&session)?
            };
            Ok(DesktopCloudWorkspace {
                session: replica.session.clone(),
                editor_updates: replica.editor.clone(),
                bucket,
            })
        })
    }

    fn prepare_migration<'a>(
        &'a mut self,
        _: &'a AccountScope,
        _: &'a str,
        _: &'a str,
    ) -> SourceFuture<'a, DesktopMigration> {
        Box::pin(async {
            Err(ClientError::Host(
                "Moving a local workspace to the cloud is not available yet.".into(),
            ))
        })
    }

    fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
        // Without a redirect, the server sends a native client back through
        // `affine://authentication`, which the operating system gives to the app.
        Box::pin(async { Ok(String::new()) })
    }

    fn open_authorization_url<'a>(
        &'a mut self,
        url: &'a str,
        _expected_state: &'a str,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            (self.0.open_url)(url);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;
    use crate::{
        cloud::tests::{NOW, Server, fresh_dir, runtime, scope, shared},
        search::tests::add_page,
    };

    #[test]
    fn block_search_keeps_accounts_apart_and_a_discard_deletes_the_index_files() {
        let dir = fresh_dir("block-search");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let shared = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(shared.clone());
        // Both accounts open the workspace `ws-1`. Each replica gets a page of its own.
        let db = |user: &str| account_path(&dir, &scope(user)).join("ws-1.db");
        let index = |user: &str| db(user).with_extension("memidx");
        for user in ["alice", "bob"] {
            block_on(host.open_workspace(&scope(user), "ws-1")).expect("open");
            let page = format!("{user}-page");
            add_page(
                &runtime,
                &db(user),
                "ws-1",
                &page,
                &format!("{user} saw a quasar"),
            );
        }
        let found = |user: &str| -> Option<Vec<String>> {
            let hits = shared.search_blocks(
                &cloud_shell_workspace_id(&scope(user), "ws-1"),
                1,
                "quasar".into(),
            )?;
            let hits = block_on(hits).expect("answer").expect("search");
            Some(hits.into_iter().map(|hit| hit.doc_id).collect())
        };
        assert_ne!(
            cloud_shell_workspace_id(&scope("alice"), "ws-1"),
            cloud_shell_workspace_id(&scope("bob"), "ws-1")
        );
        assert!(!index("alice").exists(), "an index exists before a search");
        assert_eq!(found("alice").expect("alice"), ["alice-page"]);
        assert_eq!(found("bob").expect("bob"), ["bob-page"]);
        shared.search.release_window(1);
        shared.search.join_stopped();
        assert!(index("alice").is_file() && index("bob").is_file());
        assert_eq!(found("alice").expect("alice"), ["alice-page"]);

        block_on(host.apply_account_effect(
            AuthEffect::DiscardUnsynced {
                scope: scope("alice"),
            },
            NOW,
        ))
        .expect("discard alice");
        assert!(!account_path(&dir, &scope("alice")).exists());
        assert!(
            found("alice").is_none(),
            "the discarded replica is searched"
        );
        assert!(index("bob").is_file());
        assert_eq!(found("bob").expect("bob"), ["bob-page"]);

        // An open that a discard overtakes deletes the index with the database.
        std::fs::write(db("bob").with_extension("memidx.tmp"), b"partial").expect("write");
        remove_replica_files(&shared, &scope("bob"), "ws-1").expect("remove");
        assert!(!index("bob").exists());
        assert!(!db("bob").with_extension("memidx.tmp").exists());
        assert!(!db("bob").exists());

        let _ = host.0.close_all();
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn cloud_block_search_flushes_pending_updates_before_the_periodic_tick() {
        use affine_client::EditorDocMode;
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let dir = fresh_dir("block-search-flush");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let shared = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(shared.clone());
        let workspace = block_on(host.open_workspace(&scope("alice"), "ws-1")).expect("open");
        let shell_id = cloud_shell_workspace_id(&scope("alice"), "ws-1");

        // Create a page in the session without running `tick_web_workspace`.
        let doc_id = {
            let mut session = workspace.session.lock().expect("session");
            let (doc, updates) = session
                .create_document("Cloud note", EditorDocMode::Page, None, NOW)
                .expect("create");
            session.enqueue_pending_persist_updates(updates);
            doc.id.as_str().to_owned()
        };

        // Queue a paragraph edit in `editor_updates` (`PendingUpdates`) without waiting for the
        // 250 ms periodic replica tick.
        let mut page = PageDocSession::new(&doc_id, 91).expect("page");
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Cloud note".into(),
            },
            None,
            None,
            1,
        )
        .expect("page block");
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .expect("note block");
        page.add_block(
            "para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "crimson supernova".into(),
            },
            Some("note"),
            None,
            3,
        )
        .expect("paragraph");
        workspace
            .editor_updates
            .lock()
            .expect("editor updates")
            .push_back((doc_id.clone(), page.encode_update_v1().expect("encode")));

        let hits = shared
            .search_blocks(&shell_id, 1, "supernova".into())
            .expect("cloud search");
        let hits = block_on(hits).expect("answer").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, doc_id);
        assert!(
            workspace
                .editor_updates
                .lock()
                .expect("editor updates")
                .is_empty()
        );

        // A second incremental edit in `PendingUpdates` also hits immediately without a tick.
        page.insert_text("para", "prop:text", 0, "obsidian nebula ", 4)
            .expect("insert");
        workspace
            .editor_updates
            .lock()
            .expect("editor updates")
            .push_back((doc_id.clone(), page.encode_update_v1().expect("encode")));

        let hits = shared
            .search_blocks(&shell_id, 1, "nebula".into())
            .expect("cloud search");
        let hits = block_on(hits).expect("answer").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, doc_id);

        let _ = host.0.close_all();
        std::fs::remove_dir_all(dir).expect("clean up");
    }
}

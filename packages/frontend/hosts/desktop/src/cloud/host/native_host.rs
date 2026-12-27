use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use affine_client::{
    ClientError, WorkspaceSyncProgress,
    auth::{AuthEffect, CredentialVault, TokenStamp, VaultError},
    enable_cloud::SourceFuture,
    remote::RemoteError,
};
use affine_desktop::cloud::{
    AccountScope, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
    web_replica::web_cloud_bucket,
};
use futures::channel::oneshot;

use super::{
    BlobPorts, CloudShared, Key, ReleaseWaiters, Replica, SocketHost, remove_replica_files,
};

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
    pub(crate) fn new(shared: Rc<CloudShared>) -> Self {
        static NEXT_HOST: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
        Self(shared, BTreeMap::new(), None, id)
    }

    /// Sync the blobs of the replicas that this host ticks through `ports`.
    pub(crate) fn with_blob_ports(mut self, ports: BlobPorts) -> Self {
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

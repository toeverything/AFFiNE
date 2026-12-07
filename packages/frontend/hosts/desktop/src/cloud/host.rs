//! The `DesktopCloudHost` of each native window: account effects on the replicas, the replica
//! ticks, and the browser sign-in.
//!
//! The windows of one process share [`CloudShared`]: one replica, so one SQLite writer, for
//! each account workspace, and one access token for each account. Windows that open the same
//! account workspace at once wait for one open.

use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};

use affine_client::{
    ClientError, ClientResult, auth::AuthEffect, enable_cloud::SourceFuture, remote::RemoteError,
};
use affine_desktop::cloud::{
    AccountScope, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
    web_replica::web_cloud_bucket,
};
use futures::channel::oneshot;
use tokio::runtime::Handle;

use super::{
    ports::{AccountTokens, SessionNotices, token_of},
    replica::{Replica, account_path},
    sockets::SocketHost,
    transport::ByteSocket,
};
use crate::platform::unix_ms;

type Key = (AccountScope, String);

/// The cloud state that every window of the process shares.
pub struct CloudShared {
    pub(crate) data_dir: PathBuf,
    pub(crate) runtime: Handle,
    pub(crate) sockets: Arc<dyn ByteSocket>,
    pub(crate) installation_id: String,
    pub(crate) tokens: AccountTokens,
    pub(crate) notices: SessionNotices,
    /// Open the authorization page in the system browser.
    pub(crate) open_url: Rc<dyn Fn(&str)>,
    pub(crate) replicas: RefCell<BTreeMap<Key, Replica>>,
    /// The workspaces that a window opens now, with the windows that wait for the same open.
    pub(crate) opening: RefCell<BTreeMap<Key, Vec<oneshot::Sender<()>>>>,
}

impl CloudShared {
    pub(crate) fn new(
        data_dir: PathBuf,
        runtime: Handle,
        sockets: Arc<dyn ByteSocket>,
        installation_id: String,
        open_url: Rc<dyn Fn(&str)>,
    ) -> Self {
        Self {
            data_dir,
            runtime,
            sockets,
            installation_id,
            tokens: Default::default(),
            notices: Default::default(),
            open_url,
            replicas: RefCell::default(),
            opening: RefCell::default(),
        }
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
        for ((account, id), replica) in self.replicas.borrow_mut().iter_mut() {
            if account == scope && workspace.is_none_or(|wanted| wanted == id) {
                act(replica)?;
            }
        }
        Ok(())
    }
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

pub struct NativeCloudHost(pub(crate) Rc<CloudShared>);

impl DesktopCloudHost for NativeCloudHost {
    fn tick_web_workspace(
        &mut self,
        _visible: Option<(&AccountScope, &str, &[String])>,
        now_ms: i64,
    ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
        let shared = &self.0;
        let mut errors = std::mem::take(
            &mut *shared
                .notices
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for ((scope, id), replica) in shared.replicas.borrow_mut().iter_mut() {
            if let Some(error) = replica.tick(now_ms) {
                let workspace = (error != RemoteError::SessionExpired).then(|| id.clone());
                errors.push((scope.clone(), workspace, error));
            }
        }
        errors
    }

    fn close_web_workspace(&mut self, scope: &AccountScope, id: &str) {
        if let Err(error) = self.0.close(&(scope.clone(), id.to_owned())) {
            eprintln!("AFFiNE could not close a cloud workspace: {error:#}");
        }
    }

    fn apply_account_effect(&mut self, effect: AuthEffect, now_ms: i64) -> SourceFuture<'_, ()> {
        let shared = self.0.clone();
        Box::pin(async move {
            let tokens = || {
                shared
                    .tokens
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
            };
            match effect {
                AuthEffect::ResumeSync {
                    scope,
                    access_token,
                } => {
                    if let Some(token) = &access_token {
                        tokens().insert(scope.clone(), token.clone());
                    }
                    shared.each(&scope, None, |replica| {
                        replica.resume(access_token.clone(), now_ms)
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
                        tokens().remove(&scope);
                    }
                    shared.each(&scope, workspace_id.as_deref(), |replica| {
                        replica.stop(now_ms)
                    })
                }
                AuthEffect::DiscardUnsynced { scope } => {
                    // A later sign-in downloads the workspaces again from the server.
                    tokens().remove(&scope);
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
                let now_ms = unix_ms();
                let opened = async {
                    let mut replica = Replica::open(
                        shared.data_dir.clone(),
                        scope.clone(),
                        id.to_owned(),
                        SocketHost::new(shared.sockets.clone(), shared.installation_id.clone()),
                        shared.runtime.clone(),
                        now_ms,
                    )
                    .await?;
                    if let Some(token) = token_of(&shared.tokens, scope) {
                        replica.resume(Some(token), now_ms)?;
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

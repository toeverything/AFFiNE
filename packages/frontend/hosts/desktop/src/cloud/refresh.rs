//! Refresh one native credential at a time per account.

use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

use affine_client::{
    auth::{
        AuthCoordinator, AuthError, CredentialVault, NativeCredential, NativeRefresh,
        NativeRefreshBackoff, TokenStamp,
    },
    remote::{RemoteError, RemoteResult},
};
use affine_desktop::cloud::{AccountScope, DesktopCredentialCipher, DesktopFileCredentialVault};
use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{AbortHandle, Abortable, LocalBoxFuture, Shared},
};

use super::{host::CloudShared, ports::native_adapter, transport::NativeHttp};
use crate::platform::unix_ms;

pub(super) use affine_client::auth::NATIVE_REFRESH_WINDOW_MS as REFRESH_WINDOW_MS;
const SOCKET_PROBE_INTERVAL_MS: i64 = 60_000;

type RefreshFlight = Shared<LocalBoxFuture<'static, RemoteResult<NativeCredential>>>;

pub(super) struct NativeAuth {
    http: NativeHttp,
    cipher: Arc<dyn DesktopCredentialCipher>,
    pub(super) clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    accounts: RefCell<BTreeMap<AccountScope, Account>>,
}

struct Account {
    token: NativeCredential,
    flight: Option<RefreshFlight>,
    #[cfg(test)]
    worker: Option<std::thread::JoinHandle<()>>,
    cancel: Option<CancelRefresh>,
    backoff: NativeRefreshBackoff,
    socket_probe_at_ms: i64,
}

struct CancelRefresh(AbortHandle);

impl Drop for CancelRefresh {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl NativeAuth {
    pub(super) fn new(http: NativeHttp, cipher: Arc<dyn DesktopCredentialCipher>) -> Self {
        Self {
            http,
            cipher,
            clock: Arc::new(unix_ms),
            accounts: RefCell::default(),
        }
    }

    pub(super) fn token(&self, scope: &AccountScope) -> Option<NativeCredential> {
        self.accounts
            .borrow()
            .get(scope)
            .map(|account| account.token.clone())
    }

    pub(super) fn backing_off(&self, scope: &AccountScope, now_ms: i64) -> bool {
        self.accounts
            .borrow()
            .get(scope)
            .is_some_and(|account| account.backoff.blocked(now_ms).is_some())
    }

    pub(super) fn settle_flights(&self) {
        let flights: Vec<_> = self
            .accounts
            .borrow()
            .values()
            .filter_map(|account| account.flight.clone())
            .collect();
        for flight in flights {
            let _ = flight.now_or_never();
        }
    }

    #[cfg(test)]
    pub(super) fn worker_finished(&self, scope: &AccountScope) -> Option<bool> {
        Some(
            self.accounts
                .borrow()
                .get(scope)?
                .worker
                .as_ref()?
                .is_finished(),
        )
    }

    fn install(&self, scope: &AccountScope, token: NativeCredential) -> (NativeCredential, bool) {
        let mut accounts = self.accounts.borrow_mut();
        if let Some(account) = accounts.get(scope)
            && account.token.stamp.session_epoch == token.stamp.session_epoch
            && (account.token.stamp.generation >= token.stamp.generation
                || account.token.access_token == token.access_token)
        {
            // The pending attempt changes the vault generation before it changes the token.
            return (account.token.clone(), false);
        }
        accounts.insert(
            scope.clone(),
            Account {
                token: token.clone(),
                flight: None,
                #[cfg(test)]
                worker: None,
                cancel: None,
                backoff: NativeRefreshBackoff::default(),
                socket_probe_at_ms: i64::MIN,
            },
        );
        (token, true)
    }

    pub(super) fn replay_finished(&self, scope: &AccountScope, stamp: TokenStamp, rejected: bool) {
        if let Some(account) = self.accounts.borrow_mut().get_mut(scope)
            && account.token.stamp == stamp
        {
            account
                .backoff
                .replay_finished(stamp, (self.clock)(), rejected);
        }
    }

    pub(super) fn cancel_refreshes(&self) {
        for account in self.accounts.borrow_mut().values_mut() {
            account.flight = None;
            account.cancel = None;
        }
    }

    pub(super) fn remove(&self, scope: &AccountScope) {
        self.accounts.borrow_mut().remove(scope);
    }
}

impl CloudShared {
    pub(super) fn vault(&self) -> DesktopFileCredentialVault {
        DesktopFileCredentialVault::new(
            self.data_dir.join("credentials"),
            self.auth.cipher.clone(),
            self.runtime.clone(),
        )
    }

    pub(super) fn start_refresh(
        self: &Rc<Self>,
        scope: &AccountScope,
        observed: TokenStamp,
        now_ms: i64,
        reason: NativeRefresh,
        from_socket: bool,
    ) -> Option<RefreshFlight> {
        let mut accounts = self.auth.accounts.borrow_mut();
        let account = accounts.get_mut(scope)?;
        if account.token.stamp != observed {
            return (account.token.stamp.session_epoch == observed.session_epoch).then(|| {
                futures::future::ready(Ok(account.token.clone()))
                    .boxed_local()
                    .shared()
            });
        }
        if let Some(flight) = &account.flight {
            return Some(flight.clone());
        }
        if let Some(error) = account.backoff.blocked(now_ms) {
            return Some(futures::future::ready(Err(error)).boxed_local().shared());
        }
        if from_socket
            && matches!(reason, NativeRefresh::Rejected)
            && now_ms < account.socket_probe_at_ms
        {
            return None;
        }

        let mut vault = self.vault();
        let mut port = native_adapter(self.auth.http.clone(), self.installation_id.clone(), now_ms);
        let scope = scope.clone();
        let worker_scope = scope.clone();
        let clock = self.auth.clock.clone();
        let (sender, completed) = oneshot::channel();
        let (cancel, registration) = AbortHandle::new_pair();
        // Drive local futures without occupying a Tokio blocking worker while HTTP waits.
        let worker = std::thread::Builder::new()
            .name("affine-auth-refresh".into())
            .spawn(move || {
                let mut auth = AuthCoordinator::new();
                let refreshed = auth.refresh_native_with(
                    &mut vault,
                    async |scope, attempt| port.refresh_native_checked(scope, attempt).await,
                    &worker_scope,
                    observed,
                    reason,
                );
                if let Ok(result) =
                    futures::executor::block_on(Abortable::new(refreshed, registration))
                {
                    let _ = sender.send((result, clock()));
                }
            });
        let Ok(worker) = worker else {
            account
                .backoff
                .failed(now_ms, RemoteError::TransientNetwork);
            return Some(
                futures::future::ready(Err(RemoteError::TransientNetwork))
                    .boxed_local()
                    .shared(),
            );
        };
        #[cfg(test)]
        {
            account.worker = Some(worker);
        }
        #[cfg(not(test))]
        drop(worker);
        account.cancel = Some(CancelRefresh(cancel));
        let weak = Rc::downgrade(self);
        let flight = async move {
            let completed = completed.await;
            let shared = weak.upgrade().ok_or(RemoteError::TransientNetwork)?;
            let (result, completed_at) = completed.unwrap_or_else(|_| {
                (
                    Err(RemoteError::TransientNetwork.into()),
                    (shared.auth.clock)(),
                )
            });
            let mut accounts = shared.auth.accounts.borrow_mut();
            let account = accounts
                .get_mut(&scope)
                .ok_or(RemoteError::TransientNetwork)?;
            if account.token.stamp != observed {
                return (account.token.stamp.session_epoch == observed.session_epoch)
                    .then(|| account.token.clone())
                    .ok_or(RemoteError::TransientNetwork);
            }

            account.flight = None;
            account.cancel = None;
            match result {
                Ok(Some(token)) => {
                    account.token = token.clone();
                    account.backoff.succeeded(completed_at, reason);
                    if from_socket && matches!(reason, NativeRefresh::Rejected) {
                        account.socket_probe_at_ms =
                            completed_at.saturating_add(SOCKET_PROBE_INTERVAL_MS);
                    }
                    drop(accounts);
                    if token.stamp != observed {
                        shared.publish_token(&scope, &token, completed_at);
                    }
                    Ok(token)
                }
                Err(AuthError::Remote(
                    error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted),
                )) => {
                    drop(accounts);
                    shared.stop_account(&scope, observed, error.clone(), completed_at);
                    Err(error)
                }
                result => {
                    let error = match result {
                        Err(AuthError::Remote(error @ RemoteError::RateLimited { .. })) => error,
                        _ => RemoteError::TransientNetwork,
                    };
                    account.backoff.failed(completed_at, error.clone());
                    Err(error)
                }
            }
        }
        .boxed_local()
        .shared();
        account.flight = Some(flight.clone());
        Some(flight)
    }

    pub(super) async fn renew_token(
        self: &Rc<Self>,
        scope: &AccountScope,
        observed: TokenStamp,
        now_ms: i64,
        reason: NativeRefresh,
    ) -> RemoteResult<NativeCredential> {
        self.start_refresh(scope, observed, now_ms, reason, false)
            .ok_or(RemoteError::TransientNetwork)?
            .await
    }

    pub(super) async fn install_session(
        &self,
        scope: &AccountScope,
        access_token: &str,
    ) -> RemoteResult<(NativeCredential, bool)> {
        let record = self
            .vault()
            .load(scope)
            .await
            .map_err(|_| RemoteError::TransientNetwork)?;
        let token = record
            .native_credential()
            .ok_or(RemoteError::TransientNetwork)?;
        if token.access_token != access_token
            && self.auth.token(scope).is_some_and(|cached| {
                cached.stamp.session_epoch != token.stamp.session_epoch
                    || cached.stamp.generation > token.stamp.generation
            })
        {
            return Err(RemoteError::TransientNetwork);
        }
        Ok(self.auth.install(scope, token))
    }
}

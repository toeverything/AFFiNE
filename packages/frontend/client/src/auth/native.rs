//! Refresh native access tokens with the same durable attempt as explicit refresh.

use affine_store::AccountScope;

use super::{
    AccountAccess, AccountCredentials, AuthCoordinator, AuthError, CredentialVault,
    StoredCredential, VaultError,
};
use crate::remote::{RefreshAttempt, RemoteError, SessionGrant, SessionPort};

/// The credential that a request or a connection used. Generations can repeat across sign-ins.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TokenStamp {
    pub session_epoch: u64,
    pub generation: u64,
}

/// The access credential a host can bind to a request.
#[derive(Clone, Eq, PartialEq)]
pub struct NativeCredential {
    pub stamp: TokenStamp,
    pub access_token: String,
    pub access_expires_at_ms: Option<i64>,
}

pub const NATIVE_REFRESH_WINDOW_MS: i64 = 60_000;

impl NativeCredential {
    pub fn expires_within(&self, now_ms: i64, window_ms: i64) -> bool {
        self.access_expires_at_ms
            .is_some_and(|expires| expires <= now_ms.saturating_add(window_ms.max(0)))
    }
}

impl StoredCredential {
    pub(super) fn access_expires_at_ms(&self) -> Option<i64> {
        match self {
            Self::Tokens {
                access_expires_at_ms,
                ..
            } => *access_expires_at_ms,
            Self::Cookie => None,
        }
    }
}

impl AccountCredentials {
    pub fn native_credential(&self) -> Option<NativeCredential> {
        let StoredCredential::Tokens {
            access_token,
            access_expires_at_ms,
            ..
        } = &self.credential
        else {
            return None;
        };
        (!self.session_expired).then(|| NativeCredential {
            stamp: TokenStamp {
                session_epoch: self.session_epoch,
                generation: self.generation,
            },
            access_token: access_token.clone(),
            access_expires_at_ms: *access_expires_at_ms,
        })
    }
}

/// Why the host checks the token that it observed.
#[derive(Clone, Copy)]
pub enum NativeRefresh {
    BeforeExpiry { now_ms: i64, window_ms: i64 },
    Rejected,
}

impl AuthCoordinator {
    /// The token cached for new transport operations. Explicit sign-out uses the retained token.
    pub fn native_credential(&self, scope: &AccountScope) -> Option<NativeCredential> {
        if self.access(scope) != AccountAccess::Active
            || self.pending_local_cleanup(scope).is_some()
        {
            return None;
        }
        let account = self.accounts.get(scope)?;
        Some(NativeCredential {
            stamp: TokenStamp {
                session_epoch: account.session_epoch?,
                generation: account.generation?,
            },
            access_token: account.access_token.clone()?,
            access_expires_at_ms: account.access_expires_at_ms,
        })
    }

    pub fn has_pending_native_refresh(&self, scope: &AccountScope) -> bool {
        self.accounts
            .get(scope)
            .is_some_and(|account| account.pending_native_refresh)
    }

    /// Check a native token. A host shares one call per scope and observed stamp.
    /// `None` means that the sign-in ended or changed, or that this account uses cookies.
    /// A successful check returns a token of the same sign-in.
    pub async fn refresh_native(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        observed: TokenStamp,
        reason: NativeRefresh,
    ) -> Result<Option<NativeCredential>, AuthError> {
        self.refresh_native_with(
            vault,
            async |scope, attempt| port.refresh(scope, attempt).await,
            scope,
            observed,
            reason,
        )
        .await
    }

    /// Use the host's native refresh exchange with the shared vault and generation checks.
    pub async fn refresh_native_with(
        &mut self,
        vault: &mut dyn CredentialVault,
        refresh: impl AsyncFnMut(&AccountScope, RefreshAttempt) -> Result<SessionGrant, RemoteError>,
        scope: &AccountScope,
        observed: TokenStamp,
        reason: NativeRefresh,
    ) -> Result<Option<NativeCredential>, AuthError> {
        if self.access(scope) == AccountAccess::Sealed
            || self.pending_local_cleanup(scope).is_some()
        {
            return Ok(None);
        }
        let record = match vault.load(scope).await {
            Ok(record) if record.session_epoch == observed.session_epoch => record,
            Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        if record.credential == StoredCredential::Cookie {
            return Ok(None);
        }
        let Some(token) = record.native_credential() else {
            return self.join(record).map(|_| None);
        };
        let due = match reason {
            NativeRefresh::BeforeExpiry { now_ms, window_ms } => {
                token.expires_within(now_ms, window_ms)
            }
            NativeRefresh::Rejected => true,
        };
        if record.pending_refresh.is_none() && (token.stamp != observed || !due) {
            return self.join(record).map(|_| Some(token));
        }

        match self
            .refresh_record(
                vault,
                refresh,
                record,
                observed.generation,
                Some(observed.session_epoch),
            )
            .await
        {
            Ok(_) => {}
            Err(
                AuthError::UnknownAccount
                | AuthError::Vault(VaultError::NotFound | VaultError::Revoked),
            ) => return Ok(None),
            Err(err) => return Err(err),
        }
        match vault.load(scope).await {
            Ok(record) if record.session_epoch == observed.session_epoch => {
                let token = record.native_credential();
                self.join(record).map(|_| token)
            }
            Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

/// Limit native refresh traffic after a failed exchange or repeated immediate rejections.
#[derive(Default)]
pub struct NativeRefreshBackoff {
    until: Option<(i64, RemoteError)>,
    failures: u32,
    rejection_window: Option<(i64, u32)>,
    replay_failures: u32,
    last_rejected_replay: Option<TokenStamp>,
}

impl NativeRefreshBackoff {
    pub fn blocked(&self, now_ms: i64) -> Option<RemoteError> {
        self.until
            .as_ref()
            .filter(|(until, _)| now_ms < *until)
            .map(|(_, err)| err.clone())
    }

    pub fn failed(&mut self, completed_at_ms: i64, error: RemoteError) {
        let delay = (1_000_i64 << self.failures.min(6)).min(60_000);
        let delay = match error {
            RemoteError::RateLimited {
                retry_after_ms: Some(ms),
            } => delay.max(i64::try_from(ms).unwrap_or(i64::MAX)),
            _ => delay,
        };
        self.failures = self.failures.saturating_add(1);
        self.until = Some((completed_at_ms.saturating_add(delay), error));
    }

    pub fn replay_finished(&mut self, stamp: TokenStamp, now_ms: i64, rejected: bool) {
        if !rejected {
            self.replay_failures = 0;
            return;
        }
        if self.last_rejected_replay == Some(stamp) {
            return;
        }
        self.last_rejected_replay = Some(stamp);
        let delay = (1_000_i64 << self.replay_failures.min(6)).min(60_000);
        self.replay_failures = self.replay_failures.saturating_add(1);
        let until = now_ms.saturating_add(delay);
        if self
            .until
            .as_ref()
            .is_none_or(|(existing, _)| *existing < until)
        {
            self.until = Some((until, RemoteError::TransientNetwork));
        }
    }

    pub fn succeeded(&mut self, completed_at_ms: i64, reason: NativeRefresh) {
        self.failures = 0;
        self.until = None;
        if matches!(reason, NativeRefresh::Rejected) {
            let (end, count) = self
                .rejection_window
                .filter(|(end, _)| completed_at_ms < *end)
                .unwrap_or((completed_at_ms.saturating_add(1_000), 0));
            self.rejection_window = Some((end, count + 1));
            if count >= 2 {
                self.until = Some((end, RemoteError::TransientNetwork));
            }
        }
    }
}

/// Native hosts that serialize account commands use the worker queue as their single flight.
/// Requests that queued behind the exchange join the current generation.
#[derive(Default)]
pub struct NativeRefreshQueue {
    retry: std::collections::BTreeMap<AccountScope, (u64, NativeRefreshBackoff)>,
}

impl NativeRefreshQueue {
    pub fn remove(&mut self, scope: &AccountScope) {
        self.retry.remove(scope);
    }

    pub fn replay_finished(
        &mut self,
        scope: &AccountScope,
        stamp: TokenStamp,
        now_ms: i64,
        rejected: bool,
    ) {
        if let Some((epoch, retry)) = self.retry.get_mut(scope)
            && *epoch == stamp.session_epoch
        {
            retry.replay_finished(stamp, now_ms, rejected);
        }
    }

    pub async fn refresh(
        &mut self,
        auth: &mut AuthCoordinator,
        vault: &mut dyn CredentialVault,
        exchange: impl AsyncFnMut(&AccountScope, RefreshAttempt) -> Result<SessionGrant, RemoteError>,
        request: (&AccountScope, TokenStamp, NativeRefresh, i64),
        clock: impl Fn() -> i64,
    ) -> Result<NativeCredential, RemoteError> {
        let (scope, observed, reason, now) = request;
        let current = auth
            .native_credential(scope)
            .ok_or_else(|| native_access_error(auth.access(scope)))?;
        if current.stamp.session_epoch != observed.session_epoch {
            return Err(RemoteError::TransientNetwork);
        }
        if current.stamp != observed {
            return Ok(current);
        }
        let (epoch, backoff) = self.retry.entry(scope.clone()).or_default();
        if *epoch != observed.session_epoch {
            *epoch = observed.session_epoch;
            *backoff = NativeRefreshBackoff::default();
        }
        if let Some(error) = backoff.blocked(now) {
            return Err(error);
        }
        let result = auth
            .refresh_native_with(vault, exchange, scope, observed, reason)
            .await;
        let completed_at = clock().max(now);
        match result {
            Ok(Some(credential)) => {
                if credential.stamp != observed {
                    backoff.succeeded(completed_at, reason);
                }
                Ok(credential)
            }
            Err(AuthError::Remote(
                error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted),
            )) => Err(error),
            Err(AuthError::Vault(_)) => Err(RemoteError::TransientNetwork),
            result => {
                let error = match result {
                    Err(AuthError::Remote(error @ RemoteError::RateLimited { .. })) => error,
                    _ => RemoteError::TransientNetwork,
                };
                backoff.failed(completed_at, error.clone());
                Err(error)
            }
        }
    }
}

pub fn native_access_error(access: AccountAccess) -> RemoteError {
    match access {
        AccountAccess::Active | AccountAccess::VaultLocked => RemoteError::TransientNetwork,
        AccountAccess::ReauthRequired | AccountAccess::SignedOut => RemoteError::SessionExpired,
        AccountAccess::Sealed => RemoteError::PermissionRevoked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_rejections_allow_at_most_three_refreshes_per_window() {
        let mut retry = NativeRefreshBackoff::default();
        for time in [0, 20, 40] {
            assert!(retry.blocked(time).is_none());
            retry.succeeded(time, NativeRefresh::Rejected);
        }
        assert_eq!(retry.blocked(999), Some(RemoteError::TransientNetwork));
        assert!(retry.blocked(1_000).is_none());
    }

    #[test]
    fn transient_backoff_starts_when_the_refresh_response_arrives() {
        let mut retry = NativeRefreshBackoff::default();
        retry.failed(10_000, RemoteError::TransientNetwork);
        assert_eq!(retry.blocked(10_999), Some(RemoteError::TransientNetwork));
        assert!(retry.blocked(11_000).is_none());
        let error = RemoteError::RateLimited {
            retry_after_ms: Some(4_000),
        };
        retry.failed(11_500, error.clone());
        assert_eq!(retry.blocked(15_499), Some(error));
        assert!(retry.blocked(15_500).is_none());
    }
}

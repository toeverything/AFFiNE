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

impl NativeCredential {
    pub fn expires_within(&self, now_ms: i64, window_ms: i64) -> bool {
        self.access_expires_at_ms
            .is_some_and(|expires| expires <= now_ms.saturating_add(window_ms.max(0)))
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
            Ok(record)
                if record.session_epoch == observed.session_epoch && !record.session_expired =>
            {
                Ok(record.native_credential())
            }
            Ok(record) if record.session_epoch == observed.session_epoch => {
                Err(RemoteError::SessionExpired.into())
            }
            Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

//! The host credential vault port.
//!
//! The host stores ciphertext in the platform credential store (Keychain, Keystore, or the
//! desktop credential manager). Rust owns every refresh, so each write is a compare-and-swap on
//! the record generation. Two processes that refresh one account at the same time cannot both
//! commit, and a refresh that a crash interrupted resumes from the persisted attempt.

use std::{future::Future, pin::Pin};

use affine_store::AccountScope;
use thiserror::Error;

use crate::remote::{RefreshCredential, SessionCredentials, SessionInfo};

pub type VaultResult<T> = Result<T, VaultError>;
pub type VaultFuture<'a, T> = Pin<Box<dyn Future<Output = VaultResult<T>> + 'a>>;

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum VaultError {
    #[error("no credentials are stored for this account")]
    NotFound,
    /// The store exists but cannot be read now, for example while an iOS device is locked.
    /// The account stays signed in.
    #[error("the credential store is temporarily unavailable")]
    TemporarilyUnavailable,
    #[error("the stored credentials were revoked")]
    Revoked,
    #[error("the stored credentials changed to generation {current:?}")]
    GenerationConflict { current: Option<u64> },
    #[error("credential storage failed: {0}")]
    Storage(String),
}

/// The secret part of a session as the vault keeps it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoredCredential {
    /// The browser keeps the session cookie.
    Cookie,
    Tokens {
        access_token: String,
        refresh_token: String,
        access_expires_at_ms: Option<i64>,
    },
}

impl StoredCredential {
    pub fn access_token(&self) -> Option<&str> {
        match self {
            Self::Cookie => None,
            Self::Tokens { access_token, .. } => Some(access_token),
        }
    }

    pub(crate) fn refresh_credential(&self) -> RefreshCredential {
        match self {
            Self::Cookie => RefreshCredential::Cookie,
            Self::Tokens { refresh_token, .. } => {
                RefreshCredential::RefreshToken(refresh_token.clone())
            }
        }
    }
}

impl From<SessionCredentials> for StoredCredential {
    fn from(value: SessionCredentials) -> Self {
        match value {
            SessionCredentials::Cookie => Self::Cookie,
            SessionCredentials::Tokens {
                access_token,
                refresh_token,
                access_expires_at_ms,
            } => Self::Tokens {
                access_token,
                refresh_token,
                access_expires_at_ms,
            },
        }
    }
}

/// A refresh that was sent, or that is about to be sent, and has no committed result yet.
///
/// A retry sends the same `refresh_attempt_id` with the same old credential, so the server can
/// return the successor it already issued instead of revoking the session as a replay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingRefreshRecord {
    /// The record generation that holds this attempt.
    pub expected_generation: u64,
    pub session_epoch: u64,
    pub refresh_attempt_id: String,
}

/// The vault record of one account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountCredentials {
    pub scope: AccountScope,
    /// Increases by one on each write.
    pub generation: u64,
    /// Increases by one on each sign-in. A refresh never changes it.
    pub session_epoch: u64,
    pub session: SessionInfo,
    pub credential: StoredCredential,
    pub pending_refresh: Option<PendingRefreshRecord>,
    /// The server rejected a refresh of this session, so no later caller can take the dead
    /// credential for a live one. A new sign-in clears it. For a cookie credential, an answer of
    /// the session endpoint for the same user also clears it.
    pub session_expired: bool,
}

/// Atomic, generation-checked storage of account credentials.
pub trait CredentialVault {
    fn accounts<'a>(&'a mut self) -> VaultFuture<'a, Vec<AccountScope>>;

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials>;

    /// Write `next` only when the stored generation of `next.scope` equals `expected_generation`.
    /// `None` expects no stored record. A mismatch returns [`VaultError::GenerationConflict`].
    fn compare_and_swap<'a>(
        &'a mut self,
        expected_generation: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'a, ()>;

    /// Remove the record only when its generation equals `expected_generation`.
    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_generation: u64,
    ) -> VaultFuture<'a, ()>;

    /// Whether the person signed `scope` out on purpose. A browser that still holds the cookie
    /// of such an account never signs it in again. Only a new sign-in clears the mark. A vault
    /// without cookie sessions keeps no mark.
    fn signed_out<'a>(&'a mut self, _scope: &'a AccountScope) -> VaultFuture<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Store or clear the sign-out mark of `scope`.
    fn set_signed_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _signed_out: bool,
    ) -> VaultFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

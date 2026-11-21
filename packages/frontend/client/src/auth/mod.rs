//! Account state, credentials, sign-in, and refresh coordination.
//!
//! `AuthController` holds the credentials of one workspace session. `AuthCoordinator` owns the
//! account lifecycle across sessions: sign-in, crash-safe refresh, sign-out, and revocation.

mod coordinator;
mod sign_in;
mod vault;

pub use coordinator::{
    AccountAccess, AuthCoordinator, AuthEffect, RefreshOutcome, SignOutChoice, SignOutGuard,
    SignOutProgress,
};
pub use sign_in::{CaptchaGate, RESEND_COOLDOWN_MS, SignInFlow, SignInStep};
pub use vault::{
    AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
    VaultFuture, VaultResult,
};

use thiserror::Error;

use crate::{
    HostKind,
    remote::{AccountProfile, RemoteError},
};

/// A failure of an account operation.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum AuthError {
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Remote(#[from] RemoteError),
    #[error("the server answered for a different account")]
    ScopeMismatch,
    #[error("the account is not signed in")]
    UnknownAccount,
    #[error("the sign-in step does not accept this action")]
    InvalidStep,
    #[error("a new code can be sent at {retry_at_ms}")]
    CooldownActive { retry_at_ms: i64 },
    #[error("the sign-in callback does not match the started sign-in")]
    CallbackMismatch,
    #[error("the system random source failed: {0}")]
    Random(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthSessionState {
    SignedOut,
    Authenticated { user: AccountProfile },
}

#[derive(Clone, Copy)]
pub enum ConnectionAuth<'a> {
    Browser,
    Native(Option<&'a str>),
    SignedOut,
}

pub struct AuthController {
    server_id: String,
    base_url: String,
    #[cfg(feature = "cloud-sync")]
    host_kind: HostKind,
    state: AuthSessionState,
    #[cfg(feature = "cloud-sync")]
    access_token: Option<String>,
    mutation_epoch: u64,
    #[cfg(feature = "cloud-sync")]
    signed_out: bool,
}

impl AuthController {
    pub fn new(
        server_id: impl Into<String>,
        base_url: impl Into<String>,
        host_kind: HostKind,
    ) -> Self {
        #[cfg(not(feature = "cloud-sync"))]
        let _ = host_kind;
        Self {
            server_id: server_id.into(),
            base_url: base_url.into().trim().trim_end_matches('/').to_string(),
            #[cfg(feature = "cloud-sync")]
            host_kind,
            state: AuthSessionState::SignedOut,
            #[cfg(feature = "cloud-sync")]
            access_token: None,
            mutation_epoch: 0,
            #[cfg(feature = "cloud-sync")]
            signed_out: false,
        }
    }

    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch
    }

    pub fn state(&self) -> &AuthSessionState {
        &self.state
    }

    pub fn apply_profile(&mut self, epoch: u64, user: Option<AccountProfile>) -> bool {
        if epoch != self.mutation_epoch {
            return false;
        }
        self.state = match user {
            Some(user) => AuthSessionState::Authenticated { user },
            None => AuthSessionState::SignedOut,
        };
        true
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn set_access_token(&mut self, token: Option<String>) {
        self.signed_out = false;
        self.mutation_epoch = self.mutation_epoch.saturating_add(1);
        self.access_token = token;
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn clear_session(&mut self) {
        self.signed_out = true;
        self.mutation_epoch = self.mutation_epoch.saturating_add(1);
        self.access_token = None;
        self.state = AuthSessionState::SignedOut;
    }

    #[cfg(feature = "cloud-sync")]
    pub(crate) fn connection_auth(&self) -> ConnectionAuth<'_> {
        if self.signed_out {
            return ConnectionAuth::SignedOut;
        }
        match self.host_kind {
            HostKind::Web => ConnectionAuth::Browser,
            HostKind::Native => ConnectionAuth::Native(self.access_token.as_deref()),
        }
    }
}

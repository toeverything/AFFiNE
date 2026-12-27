//! Account state, credentials, sign-in, and refresh coordination.
//!
//! `AuthController` holds the credentials of one workspace session. `AuthCoordinator` owns the
//! account lifecycle across sessions: sign-in, crash-safe refresh, sign-out, and revocation.

mod cookie;
mod coordinator;
mod native;
mod sign_in;
mod vault;

pub use cookie::CookieCheck;
pub use coordinator::{
    AccountAccess, AuthCoordinator, AuthEffect, PendingLocalCleanup, RefreshOutcome, RevokeScope,
};
pub use native::{
    NATIVE_REFRESH_WINDOW_MS, NativeCredential, NativeRefresh, NativeRefreshBackoff,
    NativeRefreshQueue, TokenStamp, native_access_error,
};
pub use sign_in::{CaptchaGate, RESEND_COOLDOWN_MS, SignInFlow, SignInStep};
pub use vault::{
    AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
    VaultFuture, VaultResult,
};

use affine_store::AccountScope;
use coordinator::AccountState;
use thiserror::Error;

use crate::{
    HostKind,
    remote::{AccountProfile, RemoteError, SessionPort},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignOutChoice {
    WaitUntilSynced,
    SaveLocalCopyThenSignOut,
    DiscardUnsyncedAndSignOut,
}

impl SignOutChoice {
    pub const ALL: [Self; 3] = [
        Self::WaitUntilSynced,
        Self::SaveLocalCopyThenSignOut,
        Self::DiscardUnsyncedAndSignOut,
    ];
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignOutGuard {
    Clear,
    UnsyncedChanges {
        pending_count: usize,
        choices: [SignOutChoice; 3],
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignOutProgress {
    /// The person must pick a [`SignOutChoice`] first.
    Blocked(SignOutGuard),
    /// Sign-out continues when a later call reports zero pending updates.
    WaitingForSync {
        pending_count: usize,
    },
    /// The account stays signed in until the host stores the local copy and calls
    /// [`AuthCoordinator::complete_local_copy_sign_out`] or
    /// [`AuthCoordinator::complete_local_copy_revoke_all_sessions`].
    SavingLocalCopy {
        effects: Vec<AuthEffect>,
    },
    SignedOut {
        effects: Vec<AuthEffect>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SignOutMode {
    SingleDevice,
    RevokeCurrentDevice,
    AllDevices,
}

impl AuthCoordinator {
    pub fn sign_out_guard(pending_count: usize) -> SignOutGuard {
        if pending_count == 0 {
            SignOutGuard::Clear
        } else {
            SignOutGuard::UnsyncedChanges {
                pending_count,
                choices: SignOutChoice::ALL,
            }
        }
    }

    /// The person asked to sign out. `pending_count` counts the unsynced updates and blobs of
    /// every workspace of the account.
    pub async fn sign_out(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
    ) -> Result<SignOutProgress, AuthError> {
        self.sign_out_with_mode(
            vault,
            port,
            scope,
            pending_count,
            choice,
            SignOutMode::SingleDevice,
        )
        .await
    }

    /// Revoke the current device session on the server, then sign this device out locally.
    ///
    /// Unlike offline-tolerant single-device [`AuthCoordinator::sign_out`], remote errors fail
    /// closed and keep local credentials intact for retry.
    pub async fn revoke_current_session(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
    ) -> Result<SignOutProgress, AuthError> {
        self.sign_out_with_mode(
            vault,
            port,
            scope,
            pending_count,
            choice,
            SignOutMode::RevokeCurrentDevice,
        )
        .await
    }

    /// Revoke every session of `scope` on the server, then sign this device out locally.
    ///
    /// Unlike single-device `sign_out`, only an explicit `Ok(())` from the server confirms that
    /// all devices were revoked before clearing local credentials.
    pub async fn revoke_all_sessions(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
    ) -> Result<SignOutProgress, AuthError> {
        self.sign_out_with_mode(
            vault,
            port,
            scope,
            pending_count,
            choice,
            SignOutMode::AllDevices,
        )
        .await
    }

    /// Cancel an unfinished guarded sign-out or revoke-all prompt without revoking remotely.
    pub fn cancel_pending_sign_out(&mut self, scope: &AccountScope) {
        if let Some(account) = self.accounts.get_mut(scope) {
            account.sign_out_after_sync = None;
            account.sign_out_after_local_copy = None;
        }
    }

    /// The revoke of the current sign-in of `scope` that the server confirmed while the local
    /// vault cleanup still waits.
    pub fn pending_local_cleanup(&self, scope: &AccountScope) -> Option<PendingLocalCleanup> {
        let account = self.accounts.get(scope)?;
        account
            .pending_local_cleanup
            .filter(|pending| account.session_epoch == Some(pending.epoch))
    }

    /// Retry the local vault cleanup of a revoke that the server confirmed for `expected_epoch`.
    /// Never touches a vault record of a newer sign-in, and keeps a deferred
    /// `AuthEffect::DiscardUnsynced`.
    pub async fn retry_local_cleanup(
        &mut self,
        vault: &mut dyn CredentialVault,
        scope: &AccountScope,
        expected_epoch: u64,
    ) -> Result<Option<SignOutProgress>, AuthError> {
        let Some(pending) = self
            .pending_local_cleanup(scope)
            .filter(|pending| pending.epoch == expected_epoch)
        else {
            return Ok(None);
        };
        // A newer sign-in in another process keeps its record and gets no sign-out mark.
        let record = match vault.load(scope).await {
            Ok(record) if record.session_epoch == expected_epoch => Some(record),
            Ok(_) => return Ok(None),
            Err(VaultError::NotFound | VaultError::Revoked) => None,
            Err(err) => return Err(err.into()),
        };
        vault.set_signed_out(scope, true).await?;
        if let Some(record) = record {
            remove_vault_epoch(vault, scope, record).await?;
        }
        // The server ended the session, so its cookie can sign nothing in again.
        let _ = vault.set_signed_out(scope, false).await;
        self.accounts.remove(scope);
        let mut effects = Vec::new();
        if pending.discard_unsynced {
            effects.push(AuthEffect::DiscardUnsynced {
                scope: scope.clone(),
            });
        }
        effects.push(AuthEffect::StopSync {
            scope: scope.clone(),
            workspace_id: None,
        });
        Ok(Some(SignOutProgress::SignedOut { effects }))
    }

    async fn sign_out_with_mode(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        mode: SignOutMode,
    ) -> Result<SignOutProgress, AuthError> {
        let account = self
            .accounts
            .get_mut(scope)
            .ok_or(AuthError::UnknownAccount)?;
        // The confirmed revoke already ended this session. A wider revoke still asks the server.
        if mode.revoke_scope().is_some()
            && account.session_epoch.is_some()
            && account
                .pending_local_cleanup
                .map(|pending| Some(pending.epoch))
                == Some(account.session_epoch)
        {
            return self.end_session(vault, port, scope, Vec::new(), mode).await;
        }
        let mut effects = Vec::new();
        if pending_count > 0 {
            match choice {
                None if account.sign_out_after_sync == Some(mode) => {
                    return Ok(SignOutProgress::WaitingForSync { pending_count });
                }
                None => {
                    return Ok(SignOutProgress::Blocked(Self::sign_out_guard(
                        pending_count,
                    )));
                }
                Some(SignOutChoice::WaitUntilSynced) => {
                    account.sign_out_after_sync = Some(mode);
                    return Ok(SignOutProgress::WaitingForSync { pending_count });
                }
                Some(SignOutChoice::SaveLocalCopyThenSignOut) => {
                    account.sign_out_after_local_copy = Some(mode);
                    return Ok(SignOutProgress::SavingLocalCopy {
                        effects: vec![AuthEffect::SaveLocalCopy {
                            scope: scope.clone(),
                        }],
                    });
                }
                Some(SignOutChoice::DiscardUnsyncedAndSignOut) => {
                    effects.push(AuthEffect::DiscardUnsynced {
                        scope: scope.clone(),
                    });
                }
            }
        }
        self.end_session(vault, port, scope, effects, mode).await
    }

    /// End the session after the host stored the local copy that
    /// [`SignOutProgress::SavingLocalCopy`] asked for.
    pub async fn complete_local_copy_sign_out(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
    ) -> Result<SignOutProgress, AuthError> {
        if !self.accounts.get(scope).is_some_and(|account| {
            account.sign_out_after_local_copy == Some(SignOutMode::SingleDevice)
        }) {
            return Err(AuthError::InvalidStep);
        }
        self.end_session(vault, port, scope, Vec::new(), SignOutMode::SingleDevice)
            .await
    }

    /// Complete a guarded `revoke_current_session` after the host durably persisted the local
    /// copy. If `new_pending_count > 0` writes arrived after the copy snapshot, blocks without
    /// calling the remote sign-out endpoint.
    pub async fn complete_local_copy_revoke_current_session(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        new_pending_count: usize,
    ) -> Result<SignOutProgress, AuthError> {
        if !self.accounts.get(scope).is_some_and(|account| {
            account.sign_out_after_local_copy == Some(SignOutMode::RevokeCurrentDevice)
        }) {
            return Err(AuthError::InvalidStep);
        }
        if new_pending_count > 0 {
            if let Some(account) = self.accounts.get_mut(scope) {
                account.sign_out_after_local_copy = None;
            }
            return Ok(SignOutProgress::Blocked(Self::sign_out_guard(
                new_pending_count,
            )));
        }
        self.end_session(
            vault,
            port,
            scope,
            Vec::new(),
            SignOutMode::RevokeCurrentDevice,
        )
        .await
    }

    /// Complete a guarded `revoke_all_sessions` after the host durably persisted the local copy.
    /// If `new_pending_count > 0` writes arrived after the copy snapshot, blocks without calling
    /// the remote revoke endpoint.
    pub async fn complete_local_copy_revoke_all_sessions(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        new_pending_count: usize,
    ) -> Result<SignOutProgress, AuthError> {
        if !self.accounts.get(scope).is_some_and(|account| {
            account.sign_out_after_local_copy == Some(SignOutMode::AllDevices)
        }) {
            return Err(AuthError::InvalidStep);
        }
        if new_pending_count > 0 {
            if let Some(account) = self.accounts.get_mut(scope) {
                account.sign_out_after_local_copy = None;
            }
            return Ok(SignOutProgress::Blocked(Self::sign_out_guard(
                new_pending_count,
            )));
        }
        self.end_session(vault, port, scope, Vec::new(), SignOutMode::AllDevices)
            .await
    }

    async fn end_session(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        mut effects: Vec<AuthEffect>,
        mode: SignOutMode,
    ) -> Result<SignOutProgress, AuthError> {
        match mode.revoke_scope() {
            // The sign-out mark goes first, so a browser cookie that an offline sign-out leaves
            // behind never signs the account in again.
            None => match vault.load(scope).await {
                Ok(record) => {
                    vault.set_signed_out(scope, true).await?;
                    let confirmed = port.sign_out(scope, &record.session.id).await.is_ok();
                    remove_vault_epoch(vault, scope, record).await?;
                    // The server ended the session, so its cookie can sign nothing in again.
                    if confirmed {
                        let _ = vault.set_signed_out(scope, false).await;
                    }
                }
                Err(VaultError::NotFound | VaultError::Revoked) => {
                    vault.set_signed_out(scope, true).await?;
                }
                Err(err) => return Err(err.into()),
            },
            Some(requested) => {
                let (target_epoch, confirmed, cached_sid) = {
                    let account = self.accounts.get(scope).ok_or(AuthError::UnknownAccount)?;
                    let confirmed = account
                        .pending_local_cleanup
                        .filter(|pending| account.session_epoch == Some(pending.epoch));
                    (account.session_epoch, confirmed, account.session_id.clone())
                };
                let loaded = match vault.load(scope).await {
                    Ok(record) => {
                        if target_epoch.is_some_and(|epoch| record.session_epoch != epoch) {
                            return Err(AuthError::InvalidStep);
                        }
                        Some(record)
                    }
                    Err(VaultError::NotFound | VaultError::Revoked) => None,
                    Err(err) => return Err(err.into()),
                };
                let effective_epoch = loaded.as_ref().map(|r| r.session_epoch).or(target_epoch);
                // Only a confirmed revoke of the same or a wider scope skips the request.
                if !confirmed.is_some_and(|pending| pending.scope >= requested) {
                    let remote_res = match requested {
                        RevokeScope::AllDevices => port.revoke_all_sessions(scope).await,
                        RevokeScope::CurrentDevice => {
                            let sid = loaded
                                .as_ref()
                                .map(|r| r.session.id.as_str())
                                .or(cached_sid.as_deref());
                            match sid {
                                Some(id) if !id.is_empty() => port.sign_out(scope, id).await,
                                _ => Err(RemoteError::SessionExpired),
                            }
                        }
                    };
                    match remote_res {
                        Ok(()) => {}
                        Err(RemoteError::SessionExpired) => {
                            if let Some(account) = self.accounts.get_mut(scope) {
                                if account.access != AccountAccess::Sealed {
                                    account.access = AccountAccess::ReauthRequired;
                                }
                                account.access_token = None;
                                account.sign_out_after_sync = None;
                                account.sign_out_after_local_copy = None;
                            }
                            return Err(AuthError::Remote(RemoteError::SessionExpired));
                        }
                        Err(err) => {
                            if let Some(account) = self.accounts.get_mut(scope) {
                                account.sign_out_after_local_copy = None;
                            }
                            return Err(err.into());
                        }
                    }
                }
                let discard = confirmed.is_some_and(|pending| pending.discard_unsynced)
                    || effects
                        .iter()
                        .any(|e| matches!(e, AuthEffect::DiscardUnsynced { .. }));
                let cleanup = match vault.set_signed_out(scope, true).await {
                    Ok(()) => match loaded {
                        Some(record) => remove_vault_epoch(vault, scope, record).await,
                        None => Ok(()),
                    },
                    Err(err) => Err(err),
                };
                if let Err(err) = cleanup {
                    if let Some(account) = self.accounts.get_mut(scope)
                        && account.session_epoch == effective_epoch
                        && let Some(epoch) = effective_epoch
                    {
                        reset_for_cleanup(account);
                        account.pending_local_cleanup = Some(PendingLocalCleanup {
                            epoch,
                            scope: confirmed
                                .map_or(requested, |pending| pending.scope.max(requested)),
                            discard_unsynced: discard,
                        });
                    }
                    return Err(err.into());
                }
                // The server ended the session, so its cookie can sign nothing in again.
                let _ = vault.set_signed_out(scope, false).await;
                if discard
                    && !effects
                        .iter()
                        .any(|e| matches!(e, AuthEffect::DiscardUnsynced { .. }))
                {
                    effects.push(AuthEffect::DiscardUnsynced {
                        scope: scope.clone(),
                    });
                }
            }
        }
        self.accounts.remove(scope);
        effects.push(AuthEffect::StopSync {
            scope: scope.clone(),
            workspace_id: None,
        });
        Ok(SignOutProgress::SignedOut { effects })
    }
}

/// The account keeps no live credential while the cleanup of a confirmed revoke waits.
fn reset_for_cleanup(account: &mut AccountState) {
    account.access = AccountAccess::ReauthRequired;
    account.access_token = None;
    account.session_id = None;
    account.sign_out_after_sync = None;
    account.sign_out_after_local_copy = None;
}

impl SignOutMode {
    /// The server sessions that the mode must end before the local sign-out.
    fn revoke_scope(self) -> Option<RevokeScope> {
        match self {
            Self::SingleDevice => None,
            Self::RevokeCurrentDevice => Some(RevokeScope::CurrentDevice),
            Self::AllDevices => Some(RevokeScope::AllDevices),
        }
    }
}

/// Remove the vault record only if its session epoch still matches `record.session_epoch`.
async fn remove_vault_epoch(
    vault: &mut dyn CredentialVault,
    scope: &AccountScope,
    record: AccountCredentials,
) -> Result<(), VaultError> {
    let target_epoch = record.session_epoch;
    match vault.remove(scope, record.generation).await {
        Ok(()) | Err(VaultError::NotFound | VaultError::Revoked) => Ok(()),
        Err(VaultError::GenerationConflict { .. }) => match vault.load(scope).await {
            Ok(reloaded) if reloaded.session_epoch == target_epoch => {
                match vault.remove(scope, reloaded.generation).await {
                    Ok(()) | Err(VaultError::NotFound | VaultError::Revoked) => Ok(()),
                    Err(err) => Err(err),
                }
            }
            Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => Ok(()),
            Err(err) => Err(err),
        },
        Err(err) => Err(err),
    }
}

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

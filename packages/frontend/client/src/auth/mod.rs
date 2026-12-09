//! Account state, credentials, sign-in, and refresh coordination.
//!
//! `AuthController` holds the credentials of one workspace session. `AuthCoordinator` owns the
//! account lifecycle across sessions: sign-in, crash-safe refresh, sign-out, and revocation.

mod coordinator;
mod sign_in;
mod vault;

pub use coordinator::{AccountAccess, AuthCoordinator, AuthEffect, RefreshOutcome};
pub use sign_in::{CaptchaGate, RESEND_COOLDOWN_MS, SignInFlow, SignInStep};
pub use vault::{
    AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
    VaultFuture, VaultResult,
};

use affine_store::AccountScope;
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

    /// Epoch whose remote revoke succeeded while local vault cleanup still remains.
    pub fn pending_revoke_all_cleanup_epoch(&self, scope: &AccountScope) -> Option<u64> {
        self.accounts.get(scope).and_then(|account| {
            account
                .session_epoch
                .filter(|epoch| account.revoke_all_local_cleanup_epoch == Some(*epoch))
        })
    }

    /// Whether remote revoke succeeded for `scope` while local vault cleanup still remains.
    pub fn has_pending_revoke_all_cleanup(&self, scope: &AccountScope) -> bool {
        self.pending_revoke_all_cleanup_epoch(scope).is_some()
    }

    /// Retry local vault cleanup for a prior remote revoke of `expected_epoch`.
    /// Never removes a vault record belonging to a newer sign-in epoch, and preserves any
    /// deferred `AuthEffect::DiscardUnsynced`.
    pub async fn retry_revoke_all_local_cleanup(
        &mut self,
        vault: &mut dyn CredentialVault,
        scope: &AccountScope,
        expected_epoch: u64,
    ) -> Result<Option<SignOutProgress>, AuthError> {
        let (pending, discard_unsynced) = self
            .accounts
            .get(scope)
            .filter(|account| {
                account.session_epoch == Some(expected_epoch)
                    && account.revoke_all_local_cleanup_epoch == Some(expected_epoch)
            })
            .map_or((false, false), |account| {
                (true, account.revoke_all_local_cleanup_discard)
            });
        if !pending {
            return Ok(None);
        }
        match vault.load(scope).await {
            Ok(record) if record.session_epoch == expected_epoch => {
                remove_vault_epoch(vault, scope, record).await?;
            }
            Ok(_) => return Ok(None),
            Err(VaultError::NotFound | VaultError::Revoked) => {}
            Err(err) => return Err(err.into()),
        }
        if self
            .accounts
            .get(scope)
            .is_some_and(|account| account.session_epoch == Some(expected_epoch))
        {
            self.accounts.remove(scope);
        }
        let mut effects = Vec::new();
        if discard_unsynced {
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
        if matches!(
            mode,
            SignOutMode::AllDevices | SignOutMode::RevokeCurrentDevice
        ) && account.session_epoch.is_some()
            && account.revoke_all_local_cleanup_epoch == account.session_epoch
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
        match mode {
            SignOutMode::SingleDevice => match vault.load(scope).await {
                Ok(record) => {
                    let _ = port.sign_out(scope, &record.session.id).await;
                    vault.remove(scope, record.generation).await?;
                }
                Err(VaultError::NotFound | VaultError::Revoked) => {}
                Err(err) => return Err(err.into()),
            },
            SignOutMode::RevokeCurrentDevice | SignOutMode::AllDevices => {
                let (target_epoch, already_revoked, saved_discard, cached_sid) = {
                    let account = self.accounts.get(scope).ok_or(AuthError::UnknownAccount)?;
                    let epoch = account.session_epoch;
                    (
                        epoch,
                        epoch.is_some() && account.revoke_all_local_cleanup_epoch == epoch,
                        account.revoke_all_local_cleanup_discard,
                        account.session_id.clone(),
                    )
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
                if !already_revoked {
                    let remote_res = match mode {
                        SignOutMode::AllDevices => port.revoke_all_sessions(scope).await,
                        SignOutMode::RevokeCurrentDevice => {
                            let sid = loaded
                                .as_ref()
                                .map(|r| r.session.id.as_str())
                                .or(cached_sid.as_deref());
                            match sid {
                                Some(id) if !id.is_empty() => port.sign_out(scope, id).await,
                                _ => Err(RemoteError::SessionExpired),
                            }
                        }
                        SignOutMode::SingleDevice => Ok(()),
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
                if let Some(record) = loaded
                    && let Err(err) = remove_vault_epoch(vault, scope, record).await
                {
                    let discard = effects
                        .iter()
                        .any(|e| matches!(e, AuthEffect::DiscardUnsynced { .. }));
                    if let Some(account) = self.accounts.get_mut(scope)
                        && account.session_epoch == effective_epoch
                    {
                        account.access = AccountAccess::ReauthRequired;
                        account.access_token = None;
                        account.session_id = None;
                        account.sign_out_after_sync = None;
                        account.sign_out_after_local_copy = None;
                        account.revoke_all_local_cleanup_epoch = effective_epoch;
                        account.revoke_all_local_cleanup_discard |= discard;
                    }
                    return Err(err.into());
                }
                if saved_discard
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

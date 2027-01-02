//! Account lifecycle across workspace sessions.
//!
//! A refresh commits in three steps, each one durable before the next starts:
//! 1. The vault stores a [`PendingRefreshRecord`] (a compare-and-swap on the record generation).
//! 2. [`SessionPort::refresh`] sends the old credential with the persisted attempt ID.
//! 3. The vault swaps in the new credential and clears the attempt, again by generation.
//!
//! A crash or a lost response between steps leaves the attempt in the vault. The next refresh
//! sends the same attempt ID with the same old credential. A refresh that finds a newer
//! generation than its caller saw joins the committed result instead of sending a request.
//! When another process writes first in step 1, the refresh reads the record again: it sends
//! the attempt that the other process stored for the same session, or joins its result.
//!
//! Account state never deletes local data. An expired session keeps the workspace writable and
//! keeps every pending update. A sign-out with unsynced changes asks the person first. A revoked
//! permission stops sync and seals the data of that account and workspace.

use std::collections::{BTreeMap, BTreeSet};

use affine_store::AccountScope;

use super::{
    AuthError, SignOutMode,
    vault::{AccountCredentials, CredentialVault, PendingRefreshRecord, VaultError},
};
use crate::remote::{RefreshAttempt, RemoteError, SessionGrant, SessionPort};
#[cfg(feature = "cloud-sync")]
use crate::{ClientResult, HostBridge, session::WorkspaceSession};

/// What the shell may show and do with the data of an account or workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountAccess {
    /// The account is signed in and syncs.
    Active,
    /// The session expired. Local editing continues and pending updates wait for a sign-in.
    ReauthRequired,
    /// The vault could not be read, for example while the device is locked. The account stays.
    VaultLocked,
    /// The server revoked access. The view closes and the data stays sealed for this account.
    Sealed,
    /// No account is signed in for this scope.
    SignedOut,
}

/// An action the host must run after an account operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthEffect {
    /// Install the credential in the sessions of the account and push the pending updates.
    ResumeSync {
        scope: AccountScope,
        access_token: Option<String>,
    },
    /// Stop sync for the account, or for one workspace of it. Pending updates stay.
    StopSync {
        scope: AccountScope,
        workspace_id: Option<String>,
    },
    /// Seal the local data of the account, or of one workspace of it, under its own scope.
    /// Another account that signs in on this device must never see it.
    Seal {
        scope: AccountScope,
        workspace_id: Option<String>,
    },
    /// Copy the unsynced workspaces of the account into local workspaces before sign-out.
    SaveLocalCopy { scope: AccountScope },
    /// Drop the unsynced updates of the account before sign-out.
    DiscardUnsynced { scope: AccountScope },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RefreshOutcome {
    /// This call committed a new credential.
    Refreshed {
        generation: u64,
        access_token: Option<String>,
    },
    /// Another caller already committed a newer credential.
    Joined {
        generation: u64,
        access_token: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct AccountState {
    pub(super) access: AccountAccess,
    pub(super) generation: Option<u64>,
    pub(super) access_token: Option<String>,
    pub(super) access_expires_at_ms: Option<i64>,
    pub(super) pending_native_refresh: bool,
    pub(super) session_id: Option<String>,
    /// Stays the same across refreshes and changes with each sign-in.
    pub(super) session_epoch: Option<u64>,
    pub(super) sign_out_after_sync: Option<SignOutMode>,
    pub(super) sign_out_after_local_copy: Option<SignOutMode>,
    /// A revoke that the server confirmed while the local vault cleanup still waits.
    pub(super) pending_local_cleanup: Option<PendingLocalCleanup>,
}

/// The sessions that a revoke ends on the server. The order is `CurrentDevice < AllDevices`:
/// a confirmed revoke covers every scope that is not greater than its own.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RevokeScope {
    CurrentDevice,
    AllDevices,
}

/// A revoke that the server confirmed for the sign-in `epoch` while the local vault cleanup
/// still waits. A retry of the same or a narrower scope sends no request again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingLocalCleanup {
    pub epoch: u64,
    pub scope: RevokeScope,
    /// The cleanup must still emit [`AuthEffect::DiscardUnsynced`].
    pub discard_unsynced: bool,
}

impl AccountState {
    pub(super) fn new(
        access: AccountAccess,
        generation: Option<u64>,
        access_token: Option<String>,
        session_id: Option<String>,
        session_epoch: Option<u64>,
    ) -> Self {
        Self {
            access,
            generation,
            access_token,
            access_expires_at_ms: None,
            pending_native_refresh: false,
            session_id,
            session_epoch,
            sign_out_after_sync: None,
            sign_out_after_local_copy: None,
            pending_local_cleanup: None,
        }
    }
}

/// The account lifecycle shared by the desktop sign-in modal and the mobile sign-in sheet.
#[derive(Debug, Default)]
pub struct AuthCoordinator {
    pub(super) accounts: BTreeMap<AccountScope, AccountState>,
    pub(super) sealed: BTreeSet<(AccountScope, Option<String>)>,
}

impl AuthCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn access(&self, scope: &AccountScope) -> AccountAccess {
        if self
            .sealed
            .iter()
            .any(|(account, workspace)| account == scope && workspace.is_none())
        {
            return AccountAccess::Sealed;
        }
        self.accounts
            .get(scope)
            .map_or(AccountAccess::SignedOut, |account| account.access)
    }

    /// The access to one workspace. A sealed account seals all of its workspaces.
    pub fn workspace_access(&self, scope: &AccountScope, workspace_id: &str) -> AccountAccess {
        if self.sealed.iter().any(|(account, workspace)| {
            account == scope && workspace.as_deref() == Some(workspace_id)
        }) {
            return AccountAccess::Sealed;
        }
        self.access(scope)
    }

    /// The accounts whose data the shell may show. Sealed accounts are left out.
    pub fn visible_accounts(&self) -> Vec<AccountScope> {
        self.accounts
            .keys()
            .filter(|scope| self.access(scope) != AccountAccess::Sealed)
            .cloned()
            .collect()
    }

    /// Load every stored account at launch. A locked vault keeps its accounts as
    /// [`AccountAccess::VaultLocked`] and never signs them out.
    pub async fn restore(
        &mut self,
        vault: &mut dyn CredentialVault,
    ) -> Result<Vec<AuthEffect>, AuthError> {
        let mut effects = Vec::new();
        for scope in vault.accounts().await? {
            // A record that a failed cleanup left behind after a sign-out stays signed out.
            if matches!(vault.signed_out(&scope).await, Ok(true)) {
                continue;
            }
            let state = match vault.load(&scope).await {
                Ok(record) if record.session_expired => {
                    let _ = self.join(record);
                    continue;
                }
                Ok(record) => {
                    let access_token = record.credential.access_token().map(str::to_string);
                    let session_id = Some(record.session.id.clone());
                    effects.push(AuthEffect::ResumeSync {
                        scope: scope.clone(),
                        access_token: access_token.clone(),
                    });
                    let mut state = AccountState::new(
                        AccountAccess::Active,
                        Some(record.generation),
                        access_token,
                        session_id,
                        Some(record.session_epoch),
                    );
                    state.access_expires_at_ms = record.credential.access_expires_at_ms();
                    state.pending_native_refresh = record.pending_refresh.is_some();
                    state
                }
                Err(VaultError::TemporarilyUnavailable) => {
                    AccountState::new(AccountAccess::VaultLocked, None, None, None, None)
                }
                Err(VaultError::NotFound | VaultError::Revoked) => continue,
                Err(err) => return Err(err.into()),
            };
            self.accounts.insert(scope, state);
        }
        Ok(effects)
    }

    /// Store the session of a completed sign-in. A sign-in to an account whose session expired
    /// resumes its sessions with the new credential.
    pub async fn complete_sign_in(
        &mut self,
        vault: &mut dyn CredentialVault,
        grant: SessionGrant,
    ) -> Result<Vec<AuthEffect>, AuthError> {
        let current = match vault.load(&grant.scope).await {
            Ok(record) => Some(record),
            Err(VaultError::NotFound | VaultError::Revoked) => None,
            Err(err) => return Err(err.into()),
        };
        self.store_sign_in(vault, grant, current.as_ref()).await
    }

    /// Store `grant` over `current`, the record that the caller read last. A record that
    /// another process wrote since then fails with [`VaultError::GenerationConflict`].
    pub(super) async fn store_sign_in(
        &mut self,
        vault: &mut dyn CredentialVault,
        grant: SessionGrant,
        current: Option<&AccountCredentials>,
    ) -> Result<Vec<AuthEffect>, AuthError> {
        let scope = grant.scope.clone();
        let (expected, session_epoch) = match current {
            Some(record) => (
                Some(record.generation),
                record.session_epoch.saturating_add(1),
            ),
            // A random first epoch keeps a sign-in after a removed record from reusing the
            // epoch, and with it an attempt, of the session before.
            None => (None, new_session_epoch()?),
        };
        let generation = expected.map_or(1, |g| g.saturating_add(1));
        let credential = grant.credentials.into();
        let record = AccountCredentials {
            scope: scope.clone(),
            generation,
            session_epoch,
            session: grant.session,
            credential,
            pending_refresh: None,
            session_expired: false,
        };
        let access_token = record.credential.access_token().map(str::to_string);
        let session_id = Some(record.session.id.clone());
        let access_expires_at_ms = record.credential.access_expires_at_ms();
        vault.compare_and_swap(expected, record).await?;
        // The stored sign-in wins: a mark that cannot be cleared only skips later cookie checks.
        let _ = vault.set_signed_out(&scope, false).await;
        self.accounts.insert(
            scope.clone(),
            AccountState {
                access_expires_at_ms,
                ..AccountState::new(
                    AccountAccess::Active,
                    Some(generation),
                    access_token.clone(),
                    session_id,
                    Some(session_epoch),
                )
            },
        );
        if self.sealed.contains(&(scope.clone(), None)) {
            return Ok(Vec::new());
        }
        Ok(vec![AuthEffect::ResumeSync {
            scope,
            access_token,
        }])
    }

    /// The generation of the credential that the coordinator last stored or read.
    pub fn generation(&self, scope: &AccountScope) -> Option<u64> {
        self.accounts
            .get(scope)
            .and_then(|account| account.generation)
    }

    pub fn access_token(&self, scope: &AccountScope) -> Option<&str> {
        self.accounts
            .get(scope)
            .and_then(|account| account.access_token.as_deref())
    }

    /// The sign-in of `scope`: it stays the same across refreshes and changes with each
    /// sign-in. `None` while no credential of the account is known.
    pub fn session_epoch(&self, scope: &AccountScope) -> Option<u64> {
        self.accounts
            .get(scope)
            .and_then(|account| account.session_epoch)
    }

    pub fn session_id(&self, scope: &AccountScope) -> Option<&str> {
        self.accounts
            .get(scope)
            .and_then(|account| account.session_id.as_deref())
    }

    /// Refresh the session of `scope`. `observed_generation` is the generation whose credential
    /// the caller saw fail.
    pub async fn refresh(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
        observed_generation: u64,
    ) -> Result<RefreshOutcome, AuthError> {
        let record = match vault.load(scope).await {
            Ok(record) => record,
            Err(VaultError::TemporarilyUnavailable) => {
                self.set_access(scope, AccountAccess::VaultLocked);
                return Err(VaultError::TemporarilyUnavailable.into());
            }
            Err(err) => return Err(err.into()),
        };
        self.refresh_record(
            vault,
            async |scope, attempt| port.refresh(scope, attempt).await,
            record,
            observed_generation,
            None,
        )
        .await
    }

    pub(super) async fn refresh_record(
        &mut self,
        vault: &mut dyn CredentialVault,
        mut refresh: impl AsyncFnMut(&AccountScope, RefreshAttempt) -> Result<SessionGrant, RemoteError>,
        record: AccountCredentials,
        observed_generation: u64,
        required_epoch: Option<u64>,
    ) -> Result<RefreshOutcome, AuthError> {
        let scope = record.scope.clone();
        if record.session_expired
            || (record.pending_refresh.is_none() && record.generation != observed_generation)
        {
            return self.join(record);
        }
        let epoch = record.session_epoch;
        let (pending, record) = match pending_of(&record, epoch) {
            Some(pending) => (pending, record),
            None => match self.persist_attempt(vault, record).await {
                Ok(stored) => stored,
                Err(AuthError::Vault(VaultError::GenerationConflict { .. })) => {
                    let current = vault.load(&scope).await?;
                    Self::check_refresh_epoch(&current, required_epoch)?;
                    match pending_of(&current, epoch) {
                        Some(pending) => (pending, current),
                        None => return self.join(current),
                    }
                }
                Err(err) => return Err(err),
            },
        };
        let attempt = RefreshAttempt {
            refresh_attempt_id: pending.refresh_attempt_id.clone(),
            credential: record.credential.refresh_credential(),
        };
        let grant = match refresh(&scope, attempt).await {
            Ok(grant) => grant,
            Err(err) => {
                return self
                    .on_refresh_failed(vault, record, err, required_epoch)
                    .await;
            }
        };
        if grant.scope != scope {
            return Err(AuthError::ScopeMismatch);
        }
        let generation = record.generation.saturating_add(1);
        let session_id = Some(grant.session.id.clone());
        let next = AccountCredentials {
            generation,
            session: grant.session,
            credential: grant.credentials.into(),
            pending_refresh: None,
            session_expired: false,
            ..record.clone()
        };
        let access_token = next.credential.access_token().map(str::to_string);
        let access_expires_at_ms = next.credential.access_expires_at_ms();
        match vault.compare_and_swap(Some(record.generation), next).await {
            Ok(()) => {}
            Err(VaultError::GenerationConflict { .. }) => {
                let current = vault.load(&scope).await?;
                Self::check_refresh_epoch(&current, required_epoch)?;
                return self.join(current);
            }
            Err(err) => return Err(err.into()),
        }
        let account = self
            .accounts
            .entry(scope.clone())
            .or_insert_with(|| AccountState::new(AccountAccess::Active, None, None, None, None));
        account.access = AccountAccess::Active;
        account.generation = Some(generation);
        account.access_token = access_token.clone();
        account.access_expires_at_ms = access_expires_at_ms;
        account.pending_native_refresh = false;
        account.session_id = session_id;
        account.session_epoch = Some(record.session_epoch);
        Ok(RefreshOutcome::Refreshed {
            generation,
            access_token,
        })
    }

    /// Step 1: persist a new attempt before any request leaves the device.
    async fn persist_attempt(
        &mut self,
        vault: &mut dyn CredentialVault,
        record: AccountCredentials,
    ) -> Result<(PendingRefreshRecord, AccountCredentials), AuthError> {
        let generation = record.generation.saturating_add(1);
        let pending = PendingRefreshRecord {
            expected_generation: generation,
            session_epoch: record.session_epoch,
            refresh_attempt_id: new_attempt_id()?,
        };
        let next = AccountCredentials {
            generation,
            pending_refresh: Some(pending.clone()),
            ..record.clone()
        };
        vault
            .compare_and_swap(Some(record.generation), next.clone())
            .await?;
        if let Some(account) = self.accounts.get_mut(&record.scope)
            && account.session_epoch == Some(record.session_epoch)
        {
            account.pending_native_refresh = true;
        }
        Ok((pending, next))
    }

    async fn on_refresh_failed(
        &mut self,
        vault: &mut dyn CredentialVault,
        record: AccountCredentials,
        err: RemoteError,
        required_epoch: Option<u64>,
    ) -> Result<RefreshOutcome, AuthError> {
        let scope = record.scope.clone();
        match err {
            RemoteError::SessionExpired => {
                // The server rejected the attempt. A retry cannot succeed, so drop it.
                let generation = record.generation.saturating_add(1);
                let next = AccountCredentials {
                    generation,
                    pending_refresh: None,
                    session_expired: true,
                    ..record.clone()
                };
                match vault
                    .compare_and_swap(Some(record.generation), next.clone())
                    .await
                {
                    Ok(()) => return self.join(next),
                    Err(VaultError::GenerationConflict { .. }) => {
                        let current = vault.load(&scope).await?;
                        Self::check_refresh_epoch(&current, required_epoch)?;
                        return self.join(current);
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            RemoteError::AccountDeleted => {
                if required_epoch.is_some() {
                    let current = vault.load(&scope).await?;
                    Self::check_refresh_epoch(&current, required_epoch)?;
                    if current.generation != record.generation {
                        return self.join(current);
                    }
                }
                self.seal(&scope, None);
            }
            RemoteError::PermissionRevoked if required_epoch.is_none() => self.seal(&scope, None),
            _ => {}
        }
        Err(err.into())
    }

    fn check_refresh_epoch(
        record: &AccountCredentials,
        required_epoch: Option<u64>,
    ) -> Result<(), AuthError> {
        if required_epoch.is_some_and(|epoch| epoch != record.session_epoch) {
            return Err(AuthError::UnknownAccount);
        }
        Ok(())
    }

    /// Take another caller's committed credential or return `SessionExpired` for an expired record.
    /// Keep the cached token and session ID for explicit sign-out within the same session epoch. Clear both when the epoch differs.
    pub(super) fn join(&mut self, record: AccountCredentials) -> Result<RefreshOutcome, AuthError> {
        if record.session_expired {
            let account = self
                .accounts
                .entry(record.scope.clone())
                .or_insert_with(|| {
                    AccountState::new(AccountAccess::ReauthRequired, None, None, None, None)
                });
            account.generation = Some(record.generation);
            account.access_expires_at_ms = None;
            account.pending_native_refresh = false;
            // A live host can still end this session explicitly after refresh is refused.
            if account.session_epoch != Some(record.session_epoch) {
                account.access_token = None;
                account.session_id = None;
            }
            account.session_epoch = Some(record.session_epoch);
            if account.access != AccountAccess::Sealed {
                account.access = AccountAccess::ReauthRequired;
            }
            return Err(RemoteError::SessionExpired.into());
        }
        let access_token = record.credential.access_token().map(str::to_string);
        let session_id = Some(record.session.id.clone());
        let account = self
            .accounts
            .entry(record.scope.clone())
            .or_insert_with(|| AccountState::new(AccountAccess::Active, None, None, None, None));
        account.generation = Some(record.generation);
        account.access_token = access_token.clone();
        account.access_expires_at_ms = record.credential.access_expires_at_ms();
        account.pending_native_refresh = record.pending_refresh.is_some();
        account.session_id = session_id;
        account.session_epoch = Some(record.session_epoch);
        if account.access != AccountAccess::Sealed {
            account.access = AccountAccess::Active;
        }
        Ok(RefreshOutcome::Joined {
            generation: record.generation,
            access_token,
        })
    }

    /// A request answered `401`. Editing continues and pending updates stay queued.
    pub fn on_session_expired(&mut self, scope: &AccountScope) -> bool {
        self.on_session_expired_inner(scope, None)
    }

    /// A request from `expected_epoch` answered `401`. Ignores stale errors after a newer sign-in.
    pub fn on_session_expired_for_epoch(
        &mut self,
        scope: &AccountScope,
        expected_epoch: u64,
    ) -> bool {
        self.on_session_expired_inner(scope, Some(expected_epoch))
    }

    fn on_session_expired_inner(
        &mut self,
        scope: &AccountScope,
        expected_epoch: Option<u64>,
    ) -> bool {
        match self.accounts.get_mut(scope) {
            Some(account)
                if account.access == AccountAccess::Active
                    && expected_epoch.is_none_or(|epoch| account.session_epoch == Some(epoch)) =>
            {
                account.access = AccountAccess::ReauthRequired;
                true
            }
            _ => false,
        }
    }

    /// The server revoked access to a workspace, or to every workspace when `workspace_id` is
    /// `None`. Sync stops at once and the data stays sealed under this account.
    pub fn on_permission_revoked(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
    ) -> Vec<AuthEffect> {
        self.on_permission_revoked_inner(scope, workspace_id, None)
    }

    /// The server revoked access during `expected_epoch`. Ignores stale revocations after a newer
    /// sign-in or sign-out.
    pub fn on_permission_revoked_for_epoch(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        expected_epoch: u64,
    ) -> Vec<AuthEffect> {
        self.on_permission_revoked_inner(scope, workspace_id, Some(expected_epoch))
    }

    fn on_permission_revoked_inner(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        expected_epoch: Option<u64>,
    ) -> Vec<AuthEffect> {
        if expected_epoch.is_some_and(|epoch| self.session_epoch(scope) != Some(epoch)) {
            return Vec::new();
        }
        self.seal(scope, workspace_id);
        let workspace_id = workspace_id.map(str::to_string);
        vec![
            AuthEffect::StopSync {
                scope: scope.clone(),
                workspace_id: workspace_id.clone(),
            },
            AuthEffect::Seal {
                scope: scope.clone(),
                workspace_id,
            },
        ]
    }

    /// Seal `scope` (or one workspace of it) only if `expected_epoch` still matches the active
    /// sign-in epoch. Returns `false` when the error is from an older sign-in or signed-out state.
    pub fn seal_for_epoch(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
        expected_epoch: u64,
    ) -> bool {
        if self.session_epoch(scope) != Some(expected_epoch) {
            return false;
        }
        self.seal(scope, workspace_id);
        true
    }

    /// Lift a seal after the server granted access again and the host reconciled the data.
    pub fn restore_access(
        &mut self,
        scope: &AccountScope,
        workspace_id: Option<&str>,
    ) -> Vec<AuthEffect> {
        self.sealed
            .remove(&(scope.clone(), workspace_id.map(str::to_string)));
        if workspace_id.is_none()
            && let Some(account) = self.accounts.get_mut(scope)
            && account.access == AccountAccess::Sealed
        {
            account.access = AccountAccess::ReauthRequired;
        }
        match self.access(scope) {
            AccountAccess::Active => vec![AuthEffect::ResumeSync {
                scope: scope.clone(),
                access_token: self.access_token(scope).map(str::to_string),
            }],
            _ => Vec::new(),
        }
    }

    fn seal(&mut self, scope: &AccountScope, workspace_id: Option<&str>) {
        self.sealed
            .insert((scope.clone(), workspace_id.map(str::to_string)));
        if workspace_id.is_none() {
            self.set_access(scope, AccountAccess::Sealed);
        }
    }

    fn set_access(&mut self, scope: &AccountScope, access: AccountAccess) {
        if let Some(account) = self.accounts.get_mut(scope) {
            account.access = access;
        }
    }

    /// Apply the session part of an effect. Returns `false` for an effect that the host runs on
    /// its storage (sealing, local copies, and discards) or that does not concern `session`.
    #[cfg(feature = "cloud-sync")]
    pub fn apply_to_session(
        effect: &AuthEffect,
        session: &mut WorkspaceSession,
        host: &mut dyn HostBridge,
        url: &str,
        now_ms: i64,
    ) -> ClientResult<bool> {
        let session_scope = session.sync_scope.clone();
        let session_workspace = session.space_id.clone();
        let matches = |scope: &AccountScope, workspace_id: Option<&String>| {
            session_scope.as_ref() == Some(scope)
                && workspace_id.is_none_or(|id| id == &session_workspace)
        };
        match effect {
            AuthEffect::ResumeSync {
                scope,
                access_token,
            } if matches(scope, None) => {
                session.refresh_sync_credentials(host, url, access_token.clone(), now_ms)?;
                Ok(true)
            }
            AuthEffect::StopSync {
                scope,
                workspace_id,
            } if matches(scope, workspace_id.as_ref()) => {
                session.sign_out_sync(host, url, now_ms)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// The stored attempt of a live session in `epoch`, if any.
fn pending_of(record: &AccountCredentials, epoch: u64) -> Option<PendingRefreshRecord> {
    record.pending_refresh.clone().filter(|pending| {
        !record.session_expired && record.session_epoch == epoch && pending.session_epoch == epoch
    })
}

/// A random nonzero epoch in the 53-bit range that JavaScript hosts read exactly.
fn new_session_epoch() -> Result<u64, AuthError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|err| AuthError::Random(err.to_string()))?;
    Ok((u64::from_le_bytes(bytes) % ((1 << 53) - 1)).max(1))
}

/// The server takes a refresh attempt ID only as a lowercase version 4 UUID.
fn new_attempt_id() -> Result<String, AuthError> {
    crate::ids::random_uuid_v4().map_err(AuthError::Random)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        auth::{
            SignOutChoice, SignOutGuard, SignOutProgress, StoredCredential, vault::VaultFuture,
        },
        test_ports::{MemoryVault, ScriptedSessionPort, block_on, grant, scope},
    };

    fn signed_in(user: &str) -> (AuthCoordinator, MemoryVault) {
        let mut auth = AuthCoordinator::new();
        let mut vault = MemoryVault::default();
        block_on(auth.complete_sign_in(&mut vault, grant(user, "s-1", "access-1", "refresh-1")))
            .unwrap();
        (auth, vault)
    }

    #[test]
    fn join_keeps_revocation_credentials_only_for_the_same_expired_sign_in() {
        let alice = scope("alice");
        let (mut auth, vault) = signed_in("alice");
        let mut record = vault.records[&alice].clone();
        let original_epoch = record.session_epoch;
        record.session_expired = true;
        assert!(matches!(
            auth.join(record.clone()),
            Err(AuthError::Remote(RemoteError::SessionExpired))
        ));
        assert_eq!(auth.access_token(&alice), Some("access-1"));
        assert_eq!(auth.session_id(&alice), Some("s-1"));
        assert!(auth.native_credential(&alice).is_none());

        record.session_epoch += 1;
        assert!(matches!(
            auth.join(record.clone()),
            Err(AuthError::Remote(RemoteError::SessionExpired))
        ));
        assert_eq!(auth.session_epoch(&alice), Some(original_epoch + 1));
        assert_eq!(auth.access_token(&alice), None);
        assert_eq!(auth.session_id(&alice), None);

        let next = grant("alice", "s-2", "access-2", "refresh-2");
        record.session_epoch += 1;
        record.session = next.session;
        record.credential = next.credentials.into();
        record.session_expired = false;
        assert!(matches!(
            auth.join(record),
            Ok(RefreshOutcome::Joined { .. })
        ));
        assert_eq!(auth.access_token(&alice), Some("access-2"));
        assert_eq!(auth.session_id(&alice), Some("s-2"));
        assert_eq!(auth.session_epoch(&alice), Some(original_epoch + 2));
        assert_eq!(auth.access(&alice), AccountAccess::Active);
    }

    #[test]
    fn native_token_preflight_uses_expiry_and_skips_ineligible_records() {
        let alice = scope("alice");
        let now_ms = 100_000;
        for (name, expiry, cookie, sealed, signed_out, refresh) in [
            ("before window", Some(160_001), false, false, false, false),
            ("inside window", Some(160_000), false, false, false, true),
            ("expired", Some(99_999), false, false, false, true),
            ("no expiry", None, false, false, false, false),
            ("cookie", Some(99_999), true, false, false, false),
            ("sealed", Some(99_999), false, true, false, false),
            ("signed out", Some(99_999), false, false, true, false),
        ] {
            let (mut auth, mut vault) = signed_in("alice");
            let record = vault.records.get_mut(&alice).unwrap();
            let observed = record.native_credential().unwrap().stamp;
            if let StoredCredential::Tokens {
                access_expires_at_ms,
                ..
            } = &mut record.credential
            {
                *access_expires_at_ms = expiry;
            }
            if cookie {
                record.credential = StoredCredential::Cookie;
            }
            if sealed {
                auth.on_permission_revoked(&alice, None);
            }
            if signed_out {
                block_on(vault.remove(&alice, observed.generation)).unwrap();
            }
            let mut port = ScriptedSessionPort::default();
            port.refresh_results
                .push_back(Ok(grant("alice", "s-1", "access-2", "refresh-2")));
            let token = block_on(auth.refresh_native(
                &mut vault,
                &mut port,
                &alice,
                observed,
                crate::auth::NativeRefresh::BeforeExpiry {
                    now_ms,
                    window_ms: 60_000,
                },
            ))
            .unwrap();
            assert_eq!(port.refresh_calls.len(), usize::from(refresh), "{name}");
            assert_eq!(
                token.map(|token| token.access_token),
                if cookie || sealed || signed_out {
                    None
                } else if refresh {
                    Some("access-2".into())
                } else {
                    Some("access-1".into())
                },
                "{name}"
            );
        }
    }

    #[test]
    fn native_refresh_uses_a_newer_generation_only_within_the_observed_sign_in() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let observed = vault.records[&alice].native_credential().unwrap().stamp;
        let mut port = ScriptedSessionPort::default();
        port.refresh_results
            .push_back(Ok(grant("alice", "s-1", "access-2", "refresh-2")));
        let recovered = block_on(auth.refresh_native(
            &mut vault,
            &mut port,
            &alice,
            observed,
            crate::auth::NativeRefresh::Rejected,
        ))
        .unwrap()
        .unwrap();
        let joined = block_on(auth.refresh_native(
            &mut vault,
            &mut port,
            &alice,
            observed,
            crate::auth::NativeRefresh::Rejected,
        ))
        .unwrap()
        .unwrap();
        assert!(joined == recovered);
        assert_eq!(port.refresh_calls.len(), 1);

        block_on(auth.complete_sign_in(
            &mut vault,
            grant("alice", "s-2", "new-sign-in", "new-refresh"),
        ))
        .unwrap();
        let stale = block_on(auth.refresh_native(
            &mut vault,
            &mut port,
            &alice,
            observed,
            crate::auth::NativeRefresh::Rejected,
        ))
        .unwrap();
        assert!(stale.is_none());
        assert_eq!(port.refresh_calls.len(), 1);
    }

    #[test]
    fn refresh_resumes_a_lost_attempt_with_the_same_id_and_credential() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        port.refresh_results
            .push_back(Err(RemoteError::TransientNetwork));
        port.refresh_results
            .push_back(Ok(grant("alice", "s-1", "access-2", "refresh-2")));

        let epoch = vault.records[&alice].session_epoch;
        assert!((1..1 << 53).contains(&epoch));
        // Step 1 is durable before the request, so the lost response leaves the attempt behind.
        let lost = block_on(auth.refresh(&mut vault, &mut port, &alice, 1));
        assert_eq!(lost, Err(AuthError::Remote(RemoteError::TransientNetwork)));
        let pending = vault.records[&alice].pending_refresh.clone().unwrap();
        assert_eq!(vault.records[&alice].generation, 2);
        assert_eq!(pending.expected_generation, 2);
        assert_eq!(pending.session_epoch, epoch);
        // The attempt goes out as a lowercase version 4 UUID.
        let id = &pending.refresh_attempt_id;
        assert_eq!(id.len(), 36);
        assert_eq!((&id[14..15], &id[8..9]), ("4", "-"));
        assert_eq!(id.to_lowercase(), *id);
        assert_eq!(auth.access(&alice), AccountAccess::Active);

        // A restarted process with a fresh coordinator retries the same attempt.
        let mut restarted = AuthCoordinator::new();
        let outcome = block_on(restarted.refresh(&mut vault, &mut port, &alice, 1)).unwrap();
        assert_eq!(
            outcome,
            RefreshOutcome::Refreshed {
                generation: 3,
                access_token: Some("access-2".into())
            }
        );
        let attempt = Some("refresh-1".to_string());
        assert_eq!(
            port.refresh_calls,
            vec![
                (pending.refresh_attempt_id.clone(), attempt.clone()),
                (pending.refresh_attempt_id, attempt),
            ]
        );
        let record = &vault.records[&alice];
        assert_eq!(record.pending_refresh, None);
        assert_eq!(record.credential.access_token(), Some("access-2"));
        assert_eq!(record.session_epoch, epoch);
        assert_eq!(restarted.generation(&alice), Some(3));
    }

    #[test]
    fn refresh_joins_a_newer_commit_and_drops_attempts_of_an_old_session() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        port.refresh_results
            .push_back(Ok(grant("alice", "s-1", "access-2", "refresh-2")));
        block_on(auth.refresh(&mut vault, &mut port, &alice, 1)).unwrap();

        // A caller that saw generation 1 fail joins generation 3 without a request.
        let joined = block_on(auth.refresh(&mut vault, &mut port, &alice, 1)).unwrap();
        assert_eq!(
            joined,
            RefreshOutcome::Joined {
                generation: 3,
                access_token: Some("access-2".into())
            }
        );
        assert_eq!(port.refresh_calls.len(), 1);

        // An attempt of an earlier sign-in never goes out with the new credential.
        let record = vault.records.get_mut(&alice).unwrap();
        record.pending_refresh = Some(PendingRefreshRecord {
            expected_generation: record.generation,
            session_epoch: 0,
            refresh_attempt_id: "stale".into(),
        });
        port.refresh_results
            .push_back(Ok(grant("alice", "s-1", "access-3", "refresh-3")));
        block_on(auth.refresh(&mut vault, &mut port, &alice, 3)).unwrap();
        let (id, token) = port.refresh_calls.last().unwrap();
        assert_ne!(id, "stale");
        assert_eq!(token.as_deref(), Some("refresh-2"));
    }

    /// A vault shared with another process, which writes once just before the first write of
    /// this process.
    struct RacingVault {
        inner: MemoryVault,
        race: Option<Box<dyn FnOnce(&mut MemoryVault)>>,
        /// The records right after the other process wrote.
        after_race: BTreeMap<AccountScope, AccountCredentials>,
    }

    impl CredentialVault for RacingVault {
        fn accounts<'a>(&'a mut self) -> VaultFuture<'a, Vec<AccountScope>> {
            self.inner.accounts()
        }

        fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            self.inner.load(scope)
        }

        fn compare_and_swap<'a>(
            &'a mut self,
            expected_generation: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'a, ()> {
            if let Some(race) = self.race.take() {
                race(&mut self.inner);
                self.after_race = self.inner.records.clone();
            }
            self.inner.compare_and_swap(expected_generation, next)
        }

        fn remove<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            expected_generation: u64,
        ) -> VaultFuture<'a, ()> {
            self.inner.remove(scope, expected_generation)
        }
    }

    #[test]
    fn a_refresh_that_loses_the_first_write_sends_the_stored_attempt_or_joins_its_result() {
        let alice = scope("alice");
        // What the other process does between the load and the first write of this refresh.
        let other_refresh = |result: Result<SessionGrant, RemoteError>| {
            Box::new(move |vault: &mut MemoryVault| {
                let mut port = ScriptedSessionPort::default();
                port.refresh_results.push_back(result);
                let _ =
                    block_on(AuthCoordinator::new().refresh(vault, &mut port, &scope("alice"), 1));
            }) as Box<dyn FnOnce(&mut MemoryVault)>
        };
        let sign_in_again: Box<dyn FnOnce(&mut MemoryVault)> = Box::new(|vault| {
            block_on(
                AuthCoordinator::new()
                    .complete_sign_in(vault, grant("alice", "s-2", "access-new", "refresh-new")),
            )
            .unwrap();
        });
        let refreshed = |generation, token: &str| {
            Ok(RefreshOutcome::Refreshed {
                generation,
                access_token: Some(token.into()),
            })
        };
        let joined = |generation, token: &str| {
            Ok(RefreshOutcome::Joined {
                generation,
                access_token: Some(token.into()),
            })
        };
        let lost = other_refresh(Err(RemoteError::TransientNetwork));
        let done = other_refresh(Ok(grant("alice", "s-1", "access-2", "refresh-2")));
        let rejected = other_refresh(Err(RemoteError::SessionExpired));
        for (name, race, expected, sends, access) in [
            (
                "stored attempt",
                lost,
                refreshed(3, "access-mine"),
                true,
                AccountAccess::Active,
            ),
            (
                "committed refresh",
                done,
                joined(3, "access-2"),
                false,
                AccountAccess::Active,
            ),
            (
                "rejected refresh",
                rejected,
                Err(AuthError::Remote(RemoteError::SessionExpired)),
                false,
                AccountAccess::ReauthRequired,
            ),
            (
                "new sign-in",
                sign_in_again,
                joined(2, "access-new"),
                false,
                AccountAccess::Active,
            ),
        ] {
            let (mut auth, inner) = signed_in("alice");
            let mut vault = RacingVault {
                inner,
                race: Some(race),
                after_race: BTreeMap::new(),
            };
            let mut port = ScriptedSessionPort::default();
            port.refresh_results.push_back(Ok(grant(
                "alice",
                "s-1",
                "access-mine",
                "refresh-mine",
            )));
            let outcome = block_on(auth.refresh(&mut vault, &mut port, &alice, 1));
            assert_eq!(outcome, expected, "{name}");
            assert_eq!(auth.access(&alice), access, "{name}");
            let record = &vault.inner.records[&alice];
            assert_eq!(record.pending_refresh, None, "{name}");
            if sends {
                // One logical attempt: the ID that the other process stored and the old
                // credential, never a second attempt.
                let stored = vault.after_race[&alice].pending_refresh.clone().unwrap();
                let attempt = (stored.refresh_attempt_id, Some("refresh-1".to_string()));
                assert_eq!(port.refresh_calls, vec![attempt], "{name}");
                assert_eq!(record.credential.access_token(), Some("access-mine"));
            } else {
                assert!(port.refresh_calls.is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn refresh_failures_keep_local_data_and_map_to_account_access() {
        let alice = scope("alice");
        for (error, access, keeps_attempt) in [
            (RemoteError::TransientNetwork, AccountAccess::Active, true),
            (
                RemoteError::RateLimited {
                    retry_after_ms: Some(5),
                },
                AccountAccess::Active,
                true,
            ),
            (
                RemoteError::SessionExpired,
                AccountAccess::ReauthRequired,
                false,
            ),
            (RemoteError::PermissionRevoked, AccountAccess::Sealed, true),
            (RemoteError::AccountDeleted, AccountAccess::Sealed, true),
        ] {
            let (mut auth, mut vault) = signed_in("alice");
            let mut port = ScriptedSessionPort::default();
            port.refresh_results.push_back(Err(error.clone()));
            let result = block_on(auth.refresh(&mut vault, &mut port, &alice, 1));
            assert_eq!(result, Err(AuthError::Remote(error.clone())), "{error:?}");
            assert_eq!(auth.access(&alice), access, "{error:?}");
            let record = &vault.records[&alice];
            assert_eq!(record.pending_refresh.is_some(), keeps_attempt, "{error:?}");
            assert_eq!(record.credential.access_token(), Some("access-1"));
        }
    }

    #[test]
    fn a_rejected_refresh_is_never_joined_by_a_later_caller() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        port.refresh_results
            .push_back(Err(RemoteError::SessionExpired));
        let expired = Err(AuthError::Remote(RemoteError::SessionExpired));
        assert_eq!(
            block_on(auth.refresh(&mut vault, &mut port, &alice, 1)),
            expired
        );
        assert!(vault.records[&alice].session_expired);
        assert_eq!(vault.records[&alice].generation, 3);

        // A second session that saw generation 1 fail, a retry of the current generation, and a
        // relaunch all keep the account in re-authentication without another request.
        for observed in [1, 3] {
            assert_eq!(
                block_on(auth.refresh(&mut vault, &mut port, &alice, observed)),
                expired
            );
            assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        }
        let mut relaunched = AuthCoordinator::new();
        assert_eq!(
            block_on(relaunched.refresh(&mut vault, &mut port, &alice, 1)),
            expired
        );
        assert_eq!(relaunched.access(&alice), AccountAccess::ReauthRequired);
        assert!(block_on(relaunched.restore(&mut vault)).unwrap().is_empty());
        assert_eq!(relaunched.access(&alice), AccountAccess::ReauthRequired);
        assert_eq!(port.refresh_calls.len(), 1);

        // Only a new sign-in clears the mark.
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-2", "a2", "r2"))).unwrap();
        assert!(!vault.records[&alice].session_expired);
        port.refresh_results
            .push_back(Ok(grant("alice", "s-2", "a3", "r3")));
        assert!(block_on(auth.refresh(&mut vault, &mut port, &alice, 4)).is_ok());
    }

    #[test]
    fn a_locked_vault_never_signs_an_account_out() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        vault.locked = true;
        let mut port = ScriptedSessionPort::default();
        assert_eq!(
            block_on(auth.refresh(&mut vault, &mut port, &alice, 1)),
            Err(AuthError::Vault(VaultError::TemporarilyUnavailable))
        );
        assert_eq!(auth.access(&alice), AccountAccess::VaultLocked);
        assert!(port.refresh_calls.is_empty());
        assert_eq!(
            block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None)),
            Err(AuthError::Vault(VaultError::TemporarilyUnavailable))
        );
        let mut relaunched = AuthCoordinator::new();
        assert!(block_on(relaunched.restore(&mut vault)).is_err());
        vault.locked = false;
        assert_eq!(vault.records.len(), 1);
        let effects = block_on(relaunched.restore(&mut vault)).unwrap();
        assert_eq!(
            effects,
            vec![AuthEffect::ResumeSync {
                scope: alice.clone(),
                access_token: Some("access-1".into())
            }]
        );
        assert_eq!(relaunched.access(&alice), AccountAccess::Active);
    }

    #[test]
    fn an_expired_session_resumes_only_for_the_same_account() {
        let alice = scope("alice");
        let bob = scope("bob");
        let (mut auth, mut vault) = signed_in("alice");
        assert!(auth.on_session_expired(&alice));
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        let first_epoch = vault.records[&alice].session_epoch;

        let effects = block_on(
            auth.complete_sign_in(&mut vault, grant("bob", "s-b", "access-b", "refresh-b")),
        )
        .unwrap();
        assert_eq!(
            effects,
            vec![AuthEffect::ResumeSync {
                scope: bob,
                access_token: Some("access-b".into())
            }]
        );
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);

        let effects = block_on(
            auth.complete_sign_in(&mut vault, grant("alice", "s-2", "access-a2", "refresh-a2")),
        )
        .unwrap();
        assert_eq!(
            effects,
            vec![AuthEffect::ResumeSync {
                scope: alice.clone(),
                access_token: Some("access-a2".into())
            }]
        );
        assert_eq!(auth.access(&alice), AccountAccess::Active);
        assert_eq!(vault.records[&alice].session_epoch, first_epoch + 1);
    }

    #[test]
    fn sign_out_with_unsynced_changes_runs_the_chosen_branch() {
        let alice = scope("alice");
        let stop = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: None,
        };
        let cases = [(
            SignOutChoice::DiscardUnsyncedAndSignOut,
            vec![
                AuthEffect::DiscardUnsynced {
                    scope: alice.clone(),
                },
                stop.clone(),
            ],
        )];
        for (choice, expected) in cases {
            let (mut auth, mut vault) = signed_in("alice");
            let mut port = ScriptedSessionPort::default();
            assert_eq!(
                block_on(auth.sign_out(&mut vault, &mut port, &alice, 3, None)),
                Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                    pending_count: 3,
                    choices: SignOutChoice::ALL
                }))
            );
            assert_eq!(vault.records.len(), 1);
            let done = block_on(auth.sign_out(&mut vault, &mut port, &alice, 3, Some(choice)));
            assert_eq!(done, Ok(SignOutProgress::SignedOut { effects: expected }));
            assert!(vault.records.is_empty());
            assert_eq!(port.sign_outs, vec!["s-1".to_string()]);
            assert_eq!(auth.access(&alice), AccountAccess::SignedOut);
        }

        // Saving a copy keeps the session until the host stored the copy. A failed copy leaves
        // the account signed in, and a retry asks for the copy again.
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        let save = Some(SignOutChoice::SaveLocalCopyThenSignOut);
        let saving = Ok(SignOutProgress::SavingLocalCopy {
            effects: vec![AuthEffect::SaveLocalCopy {
                scope: alice.clone(),
            }],
        });
        assert_eq!(
            block_on(auth.complete_local_copy_sign_out(&mut vault, &mut port, &alice)),
            Err(AuthError::InvalidStep)
        );
        for _attempt in 0..2 {
            assert_eq!(
                block_on(auth.sign_out(&mut vault, &mut port, &alice, 3, save)),
                saving
            );
            assert_eq!(vault.records.len(), 1);
            assert!(port.sign_outs.is_empty());
            assert_eq!(auth.access(&alice), AccountAccess::Active);
        }
        assert_eq!(
            block_on(auth.complete_local_copy_sign_out(&mut vault, &mut port, &alice)),
            Ok(SignOutProgress::SignedOut {
                effects: vec![stop.clone()]
            })
        );
        assert!(vault.records.is_empty());
        assert_eq!(port.sign_outs, vec!["s-1".to_string()]);
        // A new sign-in after the removed record starts a new random epoch.
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-2", "a", "r"))).unwrap();
        let first = vault.records[&alice].session_epoch;
        block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None)).unwrap();
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-3", "a", "r"))).unwrap();
        assert_ne!(vault.records[&alice].session_epoch, first);

        // Waiting keeps the account until its last update is pushed. A server that cannot be
        // reached does not block the local sign-out.
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort {
            sign_out_error: Some(RemoteError::TransientNetwork),
            ..Default::default()
        };
        let wait = Some(SignOutChoice::WaitUntilSynced);
        assert_eq!(
            block_on(auth.sign_out(&mut vault, &mut port, &alice, 2, wait)),
            Ok(SignOutProgress::WaitingForSync { pending_count: 2 })
        );
        assert_eq!(
            block_on(auth.sign_out(&mut vault, &mut port, &alice, 1, None)),
            Ok(SignOutProgress::WaitingForSync { pending_count: 1 })
        );
        assert_eq!(auth.access(&alice), AccountAccess::Active);
        assert_eq!(
            block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None)),
            Ok(SignOutProgress::SignedOut {
                effects: vec![stop]
            })
        );
        assert!(vault.records.is_empty());
    }

    #[test]
    fn revoked_access_stays_sealed_for_its_account_only() {
        let alice = scope("alice");
        let bob = scope("bob");
        let other_origin = AccountScope {
            origin: "https://other.example.com".parse().unwrap(),
            user_id: alice.user_id.clone(),
        };
        let (mut auth, mut vault) = signed_in("alice");
        assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Active);
        assert_eq!(
            auth.workspace_access(&other_origin, "ws-1"),
            AccountAccess::SignedOut
        );
        let effects = auth.on_permission_revoked(&alice, Some("ws-1"));
        let ws = Some("ws-1".to_string());
        assert_eq!(
            effects,
            vec![
                AuthEffect::StopSync {
                    scope: alice.clone(),
                    workspace_id: ws.clone()
                },
                AuthEffect::Seal {
                    scope: alice.clone(),
                    workspace_id: ws
                },
            ]
        );
        assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Sealed);
        assert_eq!(auth.workspace_access(&alice, "ws-2"), AccountAccess::Active);
        assert_eq!(
            auth.workspace_access(&other_origin, "ws-1"),
            AccountAccess::SignedOut
        );

        auth.on_permission_revoked(&alice, None);
        block_on(auth.complete_sign_in(&mut vault, grant("bob", "s-b", "a", "r"))).unwrap();
        assert_eq!(auth.visible_accounts(), vec![bob.clone()]);
        assert_eq!(auth.workspace_access(&bob, "ws-1"), AccountAccess::Active);
        let again =
            block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-3", "a3", "r3"))).unwrap();
        assert!(again.is_empty());
        assert_eq!(auth.access(&alice), AccountAccess::Sealed);

        // The fresh sign-in resumes sync once the host reconciled the sealed data.
        assert_eq!(
            auth.restore_access(&alice, None),
            vec![AuthEffect::ResumeSync {
                scope: alice.clone(),
                access_token: Some("a3".into())
            }]
        );
        assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Sealed);
        assert_eq!(auth.workspace_access(&alice, "ws-2"), AccountAccess::Active);
        let _ = auth.restore_access(&alice, Some("ws-1"));
        assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Active);
    }

    #[cfg(feature = "cloud-sync")]
    #[test]
    fn effects_reach_only_the_sessions_of_their_account_and_workspace() {
        use crate::{HostKind, MemoryHostBridge, test_peer::MemoryDocumentPeer};

        let alice = scope("alice");
        let url = "wss://app.affine.pro/socket";
        let mut host = MemoryHostBridge::new(HostKind::Native, "device");
        let mut session = WorkspaceSession::new(
            "ws-1",
            "alice",
            7,
            HostKind::Native,
            "affine-cloud",
            "https://app.affine.pro",
            0,
        )
        .unwrap();
        session
            .bind_document_peer(Box::new(MemoryDocumentPeer::default()))
            .unwrap();
        let resume = AuthEffect::ResumeSync {
            scope: alice.clone(),
            access_token: Some("token".into()),
        };
        let other_ws = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: Some("ws-2".into()),
        };
        let other_user = AuthEffect::StopSync {
            scope: scope("bob"),
            workspace_id: None,
        };
        let seal = AuthEffect::Seal {
            scope: alice.clone(),
            workspace_id: None,
        };
        let this_ws = AuthEffect::StopSync {
            scope: alice,
            workspace_id: Some("ws-1".into()),
        };
        for (effect, applied) in [
            (&resume, true),
            (&other_ws, false),
            (&other_user, false),
            (&seal, false),
            (&this_ws, true),
        ] {
            assert_eq!(
                AuthCoordinator::apply_to_session(effect, &mut session, &mut host, url, 1),
                Ok(applied),
                "{effect:?}"
            );
        }
        assert!(matches!(
            session.auth().connection_auth(),
            crate::auth::ConnectionAuth::SignedOut
        ));
    }

    #[test]
    fn revoke_all_sessions_guards_unsynced_changes_and_requires_remote_success() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();

        // 1. Unsynced changes block before any remote revoke-all RPC.
        let blocked = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 3, None));
        assert_eq!(
            blocked,
            Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                pending_count: 3,
                choices: SignOutChoice::ALL,
            }))
        );
        assert_eq!(port.revoke_all_calls, 0);
        assert_eq!(auth.access(&alice), AccountAccess::Active);

        // 2. SavingLocalCopy performs zero remote calls; new edits during copy re-block.
        let saving = block_on(auth.revoke_all_sessions(
            &mut vault,
            &mut port,
            &alice,
            3,
            Some(SignOutChoice::SaveLocalCopyThenSignOut),
        ));
        assert_eq!(
            saving,
            Ok(SignOutProgress::SavingLocalCopy {
                effects: vec![AuthEffect::SaveLocalCopy {
                    scope: alice.clone()
                }],
            })
        );
        assert_eq!(port.revoke_all_calls, 0);
        let new_edits = block_on(
            auth.complete_local_copy_revoke_all_sessions(&mut vault, &mut port, &alice, 1),
        );
        assert_eq!(
            new_edits,
            Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                pending_count: 1,
                choices: SignOutChoice::ALL,
            }))
        );
        assert_eq!(port.revoke_all_calls, 0);

        // 3. TransientNetwork / RateLimited keeps local login intact (unlike single-device sign_out).
        for err in [
            RemoteError::TransientNetwork,
            RemoteError::RateLimited {
                retry_after_ms: Some(5_000),
            },
        ] {
            port.revoke_all_results.push_back(Err(err.clone()));
            let res = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None));
            assert_eq!(res, Err(AuthError::Remote(err)));
            assert_eq!(auth.access(&alice), AccountAccess::Active);
            assert!(vault.records.contains_key(&alice));
        }
        assert_eq!(port.revoke_all_calls, 2);

        // 4. Remote Ok(()) clears vault and signs out locally.
        port.revoke_all_results.push_back(Ok(()));
        let done = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(
            done,
            Ok(SignOutProgress::SignedOut {
                effects: vec![AuthEffect::StopSync {
                    scope: alice.clone(),
                    workspace_id: None,
                }],
            })
        );
        assert_eq!(auth.access(&alice), AccountAccess::SignedOut);
        assert!(!vault.records.contains_key(&alice));

        // 5. Remote SessionExpired MUST NOT claim success or clear local credentials:
        // other devices may still be signed in, so transition to ReauthRequired and return Err.
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        port.revoke_all_results
            .push_back(Err(RemoteError::SessionExpired));
        let expired = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(expired, Err(AuthError::Remote(RemoteError::SessionExpired)));
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        assert_eq!(auth.access_token(&alice), None);
        assert!(vault.records.contains_key(&alice));
        assert_eq!(auth.pending_local_cleanup(&alice), None);
    }

    #[test]
    fn revoke_current_session_guards_unsynced_and_preserves_remote_errors() {
        let alice = scope("alice");
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();

        // 1. Unsynced changes block before any remote sign-out RPC.
        let blocked = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 2, None));
        assert_eq!(
            blocked,
            Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                pending_count: 2,
                choices: SignOutChoice::ALL,
            }))
        );
        assert!(port.sign_outs.is_empty());

        // 2. SavingLocalCopy re-blocks when new edits arrive during copy.
        let saving = block_on(auth.revoke_current_session(
            &mut vault,
            &mut port,
            &alice,
            2,
            Some(SignOutChoice::SaveLocalCopyThenSignOut),
        ));
        assert!(matches!(
            saving,
            Ok(SignOutProgress::SavingLocalCopy { .. })
        ));
        let reblocked = block_on(
            auth.complete_local_copy_revoke_current_session(&mut vault, &mut port, &alice, 1),
        );
        assert!(matches!(
            reblocked,
            Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                pending_count: 1,
                ..
            }))
        ));
        assert!(port.sign_outs.is_empty());

        // 3. Remote failure keeps local login active and vault intact for retry.
        port.sign_out_error = Some(RemoteError::TransientNetwork);
        let failed = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(
            failed,
            Err(AuthError::Remote(RemoteError::TransientNetwork))
        );
        assert_eq!(auth.access(&alice), AccountAccess::Active);
        assert!(vault.records.contains_key(&alice));

        // 4. Remote SessionExpired marks ReauthRequired and does not silently clear vault.
        port.sign_out_error = Some(RemoteError::SessionExpired);
        let expired = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(expired, Err(AuthError::Remote(RemoteError::SessionExpired)));
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        assert!(vault.records.contains_key(&alice));

        // 5. Remote Ok(()) clears vault and signs out locally.
        let (mut auth, mut vault) = signed_in("alice");
        let mut port = ScriptedSessionPort::default();
        let done = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
        assert!(matches!(done, Ok(SignOutProgress::SignedOut { .. })));
        assert_eq!(auth.access(&alice), AccountAccess::SignedOut);
        assert!(!vault.records.contains_key(&alice));
    }

    #[test]
    fn revoke_all_vault_cleanup_failure_seals_old_epoch_and_never_clears_new_sign_in() {
        let alice = scope("alice");
        let mut auth = AuthCoordinator::new();
        let mut vault = FailingCleanupVault {
            inner: MemoryVault::default(),
            fail_remove: true,
        };
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-1", "a-1", "r-1"))).unwrap();
        let old_epoch = auth.session_epoch(&alice).unwrap();
        let mut port = ScriptedSessionPort::default();
        port.revoke_all_results.push_back(Ok(()));

        // Remote succeeds with DiscardUnsynced, vault.remove fails -> old login sealed off,
        // retry does not re-hit RPC AND preserves AuthEffect::DiscardUnsynced!
        let err = block_on(auth.revoke_all_sessions(
            &mut vault,
            &mut port,
            &alice,
            2,
            Some(SignOutChoice::DiscardUnsyncedAndSignOut),
        ));
        assert_eq!(
            err,
            Err(AuthError::Vault(VaultError::TemporarilyUnavailable))
        );
        assert_eq!(port.revoke_all_calls, 1);
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        assert_eq!(auth.access_token(&alice), None);
        assert_eq!(
            auth.pending_local_cleanup(&alice)
                .map(|pending| pending.epoch),
            Some(old_epoch)
        );

        // Retrying local cleanup for old_epoch removes old vault record with zero extra RPCs
        // and still emits DiscardUnsynced + StopSync.
        let retried = block_on(auth.retry_local_cleanup(&mut vault, &alice, old_epoch));
        assert_eq!(
            retried,
            Ok(Some(SignOutProgress::SignedOut {
                effects: vec![
                    AuthEffect::DiscardUnsynced {
                        scope: alice.clone()
                    },
                    AuthEffect::StopSync {
                        scope: alice.clone(),
                        workspace_id: None,
                    },
                ],
            }))
        );
        assert_eq!(port.revoke_all_calls, 1);
        assert!(!vault.inner.records.contains_key(&alice));

        // Re-entrant revoke_all_sessions retry also preserves DiscardUnsynced with 0 extra RPCs.
        let mut auth_re = AuthCoordinator::new();
        let mut vault_re = FailingCleanupVault {
            inner: MemoryVault::default(),
            fail_remove: true,
        };
        block_on(auth_re.complete_sign_in(&mut vault_re, grant("alice", "s-1", "a-1", "r-1")))
            .unwrap();
        let mut port_re = ScriptedSessionPort::default();
        port_re.revoke_all_results.push_back(Ok(()));
        assert!(
            block_on(auth_re.revoke_all_sessions(
                &mut vault_re,
                &mut port_re,
                &alice,
                1,
                Some(SignOutChoice::DiscardUnsyncedAndSignOut),
            ))
            .is_err()
        );
        let reentrant =
            block_on(auth_re.revoke_all_sessions(&mut vault_re, &mut port_re, &alice, 0, None));
        assert_eq!(
            reentrant,
            Ok(SignOutProgress::SignedOut {
                effects: vec![
                    AuthEffect::DiscardUnsynced {
                        scope: alice.clone()
                    },
                    AuthEffect::StopSync {
                        scope: alice.clone(),
                        workspace_id: None,
                    },
                ],
            })
        );
        assert_eq!(port_re.revoke_all_calls, 1);

        // Case B: a new sign-in happens before late retry of old_epoch -> new login stays intact.
        let mut auth = AuthCoordinator::new();
        let mut vault = FailingCleanupVault {
            inner: MemoryVault::default(),
            fail_remove: true,
        };
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-1", "a-1", "r-1"))).unwrap();
        let old_epoch = auth.session_epoch(&alice).unwrap();
        let mut port = ScriptedSessionPort::default();
        port.revoke_all_results.push_back(Ok(()));
        assert!(
            block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None)).is_err()
        );

        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-2", "a-2", "r-2"))).unwrap();
        let new_epoch = auth.session_epoch(&alice).unwrap();
        assert_ne!(old_epoch, new_epoch);
        let stale_retry = block_on(auth.retry_local_cleanup(&mut vault, &alice, old_epoch));
        assert_eq!(stale_retry, Ok(None));
        assert_eq!(auth.access(&alice), AccountAccess::Active);
        assert_eq!(auth.access_token(&alice), Some("a-2"));
        assert_eq!(vault.inner.records[&alice].session.id, "s-2");
    }

    /// A vault whose next record removal fails while `fail_remove` is set.
    struct FailingCleanupVault {
        inner: MemoryVault,
        fail_remove: bool,
    }

    impl CredentialVault for FailingCleanupVault {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            self.inner.accounts()
        }
        fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            self.inner.load(scope)
        }
        fn compare_and_swap(
            &mut self,
            expected_generation: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            self.inner.compare_and_swap(expected_generation, next)
        }
        fn remove<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            expected_generation: u64,
        ) -> VaultFuture<'a, ()> {
            if self.fail_remove {
                self.fail_remove = false;
                return Box::pin(async { Err(VaultError::TemporarilyUnavailable) });
            }
            self.inner.remove(scope, expected_generation)
        }
        fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
            self.inner.signed_out(scope)
        }
        fn set_signed_out<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            signed_out: bool,
        ) -> VaultFuture<'a, ()> {
            self.inner.set_signed_out(scope, signed_out)
        }
    }

    #[test]
    fn a_confirmed_device_revoke_never_stands_in_for_a_revoke_of_all_devices() {
        let alice = scope("alice");
        let failed_device_revoke = || {
            let mut auth = AuthCoordinator::new();
            let mut vault = FailingCleanupVault {
                inner: MemoryVault::default(),
                fail_remove: true,
            };
            block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-1", "a-1", "r-1")))
                .unwrap();
            let mut port = ScriptedSessionPort::default();
            let failed =
                block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
            assert_eq!(
                failed,
                Err(AuthError::Vault(VaultError::TemporarilyUnavailable))
            );
            let pending = auth.pending_local_cleanup(&alice).unwrap();
            assert_eq!(pending.scope, RevokeScope::CurrentDevice);
            assert_eq!(port.sign_outs, vec!["s-1".to_string()]);
            (auth, vault, port)
        };

        // The same scope finishes the cleanup without a request.
        let (mut auth, mut vault, mut port) = failed_device_revoke();
        let retried = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
        assert!(matches!(retried, Ok(SignOutProgress::SignedOut { .. })));
        assert_eq!(port.sign_outs.len(), 1);
        assert_eq!(port.revoke_all_calls, 0);
        assert!(!vault.inner.records.contains_key(&alice));

        // A revoke of all devices asks the server. Without its confirmation the other devices
        // may still be signed in, so the call never reports a sign-out.
        let (mut auth, mut vault, mut port) = failed_device_revoke();
        port.revoke_all_results
            .push_back(Err(RemoteError::SessionExpired));
        let all = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(all, Err(AuthError::Remote(RemoteError::SessionExpired)));
        assert_eq!(port.revoke_all_calls, 1);
        assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
        assert!(vault.inner.records.contains_key(&alice));
        assert_eq!(
            auth.pending_local_cleanup(&alice)
                .map(|pending| pending.scope),
            Some(RevokeScope::CurrentDevice)
        );

        // A confirmed revoke of all devices widens the scope, and a later device revoke sends
        // nothing.
        let (mut auth, mut vault, mut port) = failed_device_revoke();
        vault.fail_remove = true;
        port.revoke_all_results.push_back(Ok(()));
        let all = block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None));
        assert_eq!(
            all,
            Err(AuthError::Vault(VaultError::TemporarilyUnavailable))
        );
        assert_eq!(
            auth.pending_local_cleanup(&alice)
                .map(|pending| pending.scope),
            Some(RevokeScope::AllDevices)
        );
        let device = block_on(auth.revoke_current_session(&mut vault, &mut port, &alice, 0, None));
        assert!(matches!(device, Ok(SignOutProgress::SignedOut { .. })));
        assert_eq!((port.sign_outs.len(), port.revoke_all_calls), (1, 1));
        // The server ended every session, so the mark goes with the record.
        assert!(!vault.inner.signed_out.contains(&alice));
    }

    fn cookie_grant(user: &str) -> SessionGrant {
        SessionGrant {
            credentials: crate::remote::SessionCredentials::Cookie,
            ..grant(user, "", "", "")
        }
    }

    fn cookie_signed_in(users: &[&str]) -> (AuthCoordinator, MemoryVault) {
        let mut auth = AuthCoordinator::new();
        let mut vault = MemoryVault::default();
        for user in users {
            block_on(auth.complete_sign_in(&mut vault, cookie_grant(user))).unwrap();
        }
        (auth, vault)
    }

    fn check(
        auth: &mut AuthCoordinator,
        vault: &mut dyn CredentialVault,
        answer: Option<Result<SessionGrant, RemoteError>>,
        user: &str,
    ) -> (Result<Vec<AuthEffect>, AuthError>, usize) {
        let mut port = ScriptedSessionPort::default();
        port.refresh_results.extend(answer);
        let result = block_on(auth.revalidate_cookie_session(vault, &mut port, &scope(user)));
        let sent = port.refresh_calls.len();
        if let Ok(check) = &result {
            // Only a request that the server answered counts as an answer.
            assert!(!check.answered || sent == 1, "{user}");
        }
        (result.map(|check| check.effects), sent)
    }

    #[test]
    fn a_cookie_check_keeps_a_live_session_and_heals_an_expired_one_across_restarts() {
        let alice = scope("alice");
        let (mut auth, mut vault) = cookie_signed_in(&["alice"]);
        let (generation, epoch, writes) = (
            auth.generation(&alice),
            auth.session_epoch(&alice),
            vault.writes,
        );
        // The page came back after an hour, then the network came back.
        for _trigger in ["visible", "online"] {
            let (result, sent) = check(
                &mut auth,
                &mut vault,
                Some(Ok(cookie_grant("alice"))),
                "alice",
            );
            assert_eq!((result, sent), (Ok(Vec::new()), 1));
            assert_eq!(auth.generation(&alice), generation);
            assert_eq!(auth.session_epoch(&alice), epoch);
            assert_eq!(vault.writes, writes);
        }

        // A stored expiry restores as re-authentication and heals with the same sign-in.
        vault.records.get_mut(&alice).unwrap().session_expired = true;
        let mut restarted = AuthCoordinator::new();
        assert!(block_on(restarted.restore(&mut vault)).unwrap().is_empty());
        assert_eq!(restarted.access(&alice), AccountAccess::ReauthRequired);
        let (result, sent) = check(
            &mut restarted,
            &mut vault,
            Some(Ok(cookie_grant("alice"))),
            "alice",
        );
        let resume = AuthEffect::ResumeSync {
            scope: alice.clone(),
            access_token: None,
        };
        assert_eq!((result, sent), (Ok(vec![resume.clone()]), 1));
        assert_eq!(restarted.access(&alice), AccountAccess::Active);
        assert!(!vault.records[&alice].session_expired);
        assert_eq!(vault.records[&alice].session_epoch, epoch.unwrap());
        let mut again = AuthCoordinator::new();
        assert_eq!(block_on(again.restore(&mut vault)).unwrap(), vec![resume]);
        assert_eq!(again.access(&alice), AccountAccess::Active);
    }

    #[test]
    fn only_an_answer_without_the_user_expires_a_cookie_session() {
        let alice = scope("alice");
        let stop = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: None,
        };
        for (answer, result, access) in [
            (
                RemoteError::TransientNetwork,
                Err(AuthError::Remote(RemoteError::TransientNetwork)),
                AccountAccess::Active,
            ),
            (
                RemoteError::RateLimited {
                    retry_after_ms: None,
                },
                Err(AuthError::Remote(RemoteError::RateLimited {
                    retry_after_ms: None,
                })),
                AccountAccess::Active,
            ),
            (
                RemoteError::Protocol("502".into()),
                Err(AuthError::Remote(RemoteError::Protocol("502".into()))),
                AccountAccess::Active,
            ),
            (
                RemoteError::SessionExpired,
                Ok(vec![stop.clone()]),
                AccountAccess::ReauthRequired,
            ),
        ] {
            let (mut auth, mut vault) = cookie_signed_in(&["alice"]);
            let epoch = auth.session_epoch(&alice);
            let (got, _) = check(&mut auth, &mut vault, Some(Err(answer.clone())), "alice");
            assert_eq!(got, result, "{answer:?}");
            assert_eq!(auth.access(&alice), access, "{answer:?}");
            let record = &vault.records[&alice];
            assert_eq!(record.session_expired, access != AccountAccess::Active);
            assert_eq!(auth.session_epoch(&alice), epoch, "{answer:?}");
        }

        // Without a record the first check of an anonymous page stays signed out.
        let mut auth = AuthCoordinator::new();
        let mut vault = MemoryVault::default();
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Err(RemoteError::SessionExpired)),
            "alice",
        );
        assert_eq!((got, sent), (Ok(Vec::new()), 1));
        assert_eq!(auth.access(&alice), AccountAccess::SignedOut);
        assert!(vault.records.is_empty());
    }

    /// A vault where another tab signs the account out while the session check is out.
    struct SignOutDuringCheck {
        inner: MemoryVault,
        checks: usize,
    }

    impl CredentialVault for SignOutDuringCheck {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            self.inner.accounts()
        }
        fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            self.inner.load(scope)
        }
        fn compare_and_swap(
            &mut self,
            expected_generation: Option<u64>,
            next: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            self.inner.compare_and_swap(expected_generation, next)
        }
        fn remove<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            generation: u64,
        ) -> VaultFuture<'a, ()> {
            self.inner.remove(scope, generation)
        }
        fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
            self.checks += 1;
            if self.checks == 2 {
                self.inner.signed_out.insert(scope.clone());
                self.inner.records.remove(scope);
            }
            self.inner.signed_out(scope)
        }
    }

    #[test]
    fn a_signed_out_account_never_comes_back_through_its_cookie() {
        let alice = scope("alice");
        // Offline: the server never heard the sign-out, so the browser keeps a live cookie.
        let (mut auth, mut vault) = cookie_signed_in(&["alice"]);
        let mut port = ScriptedSessionPort {
            sign_out_error: Some(RemoteError::TransientNetwork),
            ..Default::default()
        };
        let done = block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None));
        assert!(matches!(done, Ok(SignOutProgress::SignedOut { .. })));
        assert!(vault.signed_out.contains(&alice));
        for _trigger in ["restart", "online", "visible"] {
            let mut restarted = AuthCoordinator::new();
            assert!(block_on(restarted.restore(&mut vault)).unwrap().is_empty());
            let (got, sent) = check(
                &mut restarted,
                &mut vault,
                Some(Ok(cookie_grant("alice"))),
                "alice",
            );
            assert_eq!((got, sent), (Ok(Vec::new()), 0));
            assert_eq!(restarted.access(&alice), AccountAccess::SignedOut);
            assert!(vault.records.is_empty());
        }

        // A sign-out in another tab while the check is out drops its late answer, and the
        // surviving tab stops sync and leaves the account at once.
        let (mut auth, inner) = cookie_signed_in(&["alice"]);
        let mut vault = SignOutDuringCheck { inner, checks: 0 };
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("alice"))),
            "alice",
        );
        let stop = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: None,
        };
        assert_eq!((got, sent), (Ok(vec![stop]), 1));
        assert!(vault.inner.records.is_empty());
        assert_eq!(auth.access(&alice), AccountAccess::SignedOut);

        // A record that a failed cleanup left behind restores as signed out.
        let (_, mut vault) = cookie_signed_in(&["alice"]);
        vault.signed_out.insert(alice.clone());
        let mut restarted = AuthCoordinator::new();
        assert!(block_on(restarted.restore(&mut vault)).unwrap().is_empty());
        assert_eq!(restarted.access(&alice), AccountAccess::SignedOut);

        // A sign-out that the server confirmed drops the mark with the record, so a later
        // sign-in on another page of the origin comes back here.
        let (mut auth, mut vault) = cookie_signed_in(&["alice"]);
        let mut port = ScriptedSessionPort::default();
        block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None)).unwrap();
        assert!(vault.records.is_empty() && vault.signed_out.is_empty());

        // Only a new sign-in clears the mark.
        let mut auth = AuthCoordinator::new();
        let mut vault = MemoryVault::default();
        vault.signed_out.insert(alice.clone());
        block_on(auth.complete_sign_in(&mut vault, cookie_grant("alice"))).unwrap();
        assert!(vault.signed_out.is_empty());
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("alice"))),
            "alice",
        );
        assert_eq!((got, sent), (Ok(Vec::new()), 1));
    }

    #[test]
    fn a_cookie_check_answers_only_for_its_own_account() {
        let (alice, bob) = (scope("alice"), scope("bob"));
        let (mut auth, mut vault) = cookie_signed_in(&["alice", "bob"]);
        let bob_before = (auth.generation(&bob), auth.session_epoch(&bob));
        // A late answer for A, after the browser switched to B, never touches B.
        for answer in [Err(RemoteError::SessionExpired), Ok(cookie_grant("alice"))] {
            check(&mut auth, &mut vault, Some(answer), "alice")
                .0
                .unwrap();
            assert_eq!(auth.access(&bob), AccountAccess::Active);
            assert_eq!(
                (auth.generation(&bob), auth.session_epoch(&bob)),
                bob_before
            );
        }
        assert_eq!(auth.access(&alice), AccountAccess::Active);
        // An answer for B to a check of A tells that A has no session in this browser.
        let (got, _) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("bob"))),
            "alice",
        );
        let stop = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: None,
        };
        assert_eq!(got, Ok(vec![stop]));
        assert!(vault.records[&alice].session_expired);
        assert_eq!(auth.access(&bob), AccountAccess::Active);

        // A sealed account sends no check and stays sealed.
        auth.on_permission_revoked(&alice, None);
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("alice"))),
            "alice",
        );
        assert_eq!((got, sent), (Ok(Vec::new()), 0));
        assert_eq!(auth.access(&alice), AccountAccess::Sealed);

        // A token credential never takes the cookie path.
        let (mut auth, mut vault) = signed_in("carol");
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("carol"))),
            "carol",
        );
        assert_eq!((got, sent), (Ok(Vec::new()), 0));

        // A new sign-in in another process during the check drops a late expiry.
        let (mut auth, inner) = cookie_signed_in(&["alice"]);
        let mut vault = RacingVault {
            inner,
            race: Some(Box::new(|vault: &mut MemoryVault| {
                block_on(AuthCoordinator::new().complete_sign_in(vault, cookie_grant("alice")))
                    .unwrap();
            })),
            after_race: BTreeMap::new(),
        };
        let (got, _) = check(
            &mut auth,
            &mut vault,
            Some(Err(RemoteError::SessionExpired)),
            "alice",
        );
        assert_eq!(got, Ok(Vec::new()));
        assert!(!vault.inner.records[&alice].session_expired);
        assert_eq!(auth.access(&alice), AccountAccess::Active);
    }

    #[test]
    fn a_late_cookie_answer_never_replaces_a_sign_in_of_another_tab() {
        let alice = scope("alice");
        let mut auth = AuthCoordinator::new();
        let mut vault = RacingVault {
            inner: MemoryVault::default(),
            race: Some(Box::new(|vault: &mut MemoryVault| {
                let grant = SessionGrant {
                    credentials: crate::remote::SessionCredentials::Cookie,
                    ..grant("alice", "s-other", "", "")
                };
                block_on(AuthCoordinator::new().complete_sign_in(vault, grant)).unwrap();
            })),
            after_race: BTreeMap::new(),
        };
        // The check of the start found no record, and the other tab signs in before the answer.
        let (got, sent) = check(
            &mut auth,
            &mut vault,
            Some(Ok(cookie_grant("alice"))),
            "alice",
        );
        assert_eq!((got, sent), (Ok(Vec::new()), 1));
        let record = &vault.inner.records[&alice];
        assert_eq!(record, &vault.after_race[&alice]);
        assert_eq!(record.session.id, "s-other");
        assert_eq!(auth.access(&alice), AccountAccess::SignedOut);
    }

    #[test]
    fn a_late_cleanup_retry_leaves_a_new_sign_in_unmarked() {
        let alice = scope("alice");
        let mut auth = AuthCoordinator::new();
        let mut vault = FailingCleanupVault {
            inner: MemoryVault::default(),
            fail_remove: true,
        };
        block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-1", "a-1", "r-1"))).unwrap();
        let old_epoch = auth.session_epoch(&alice).unwrap();
        let mut port = ScriptedSessionPort::default();
        port.revoke_all_results.push_back(Ok(()));
        assert!(
            block_on(auth.revoke_all_sessions(&mut vault, &mut port, &alice, 0, None)).is_err()
        );
        // Another process signs in again before this one retries its cleanup.
        block_on(
            AuthCoordinator::new()
                .complete_sign_in(&mut vault.inner, grant("alice", "s-2", "a-2", "r-2")),
        )
        .unwrap();
        let retried = block_on(auth.retry_local_cleanup(&mut vault, &alice, old_epoch));
        assert_eq!(retried, Ok(None));
        assert!(!vault.inner.signed_out.contains(&alice));
        assert_eq!(vault.inner.records[&alice].session.id, "s-2");
    }

    #[test]
    fn a_cookie_of_another_account_expires_the_stored_record() {
        let alice = scope("alice");
        let (mut auth, mut vault) = cookie_signed_in(&["alice"]);
        let epoch = vault.records[&alice].session_epoch;
        let effects = block_on(auth.expire_cookie_session(&mut vault, &alice)).unwrap();
        let stop = AuthEffect::StopSync {
            scope: alice.clone(),
            workspace_id: None,
        };
        assert_eq!(effects, vec![stop]);
        assert!(vault.records[&alice].session_expired);
        assert_eq!(vault.records[&alice].session_epoch, epoch);
        let mut restarted = AuthCoordinator::new();
        assert!(block_on(restarted.restore(&mut vault)).unwrap().is_empty());
        assert_eq!(restarted.access(&alice), AccountAccess::ReauthRequired);
    }

    #[test]
    fn epoch_gated_auth_errors_ignore_stale_sign_in_and_apply_to_current_sign_in() {
        #[derive(Clone, Copy)]
        enum Kind {
            SessionExpired,
            AccountDeleted,
            PermissionRevokedAccount,
            PermissionRevokedWorkspace,
        }

        for kind in [
            Kind::SessionExpired,
            Kind::AccountDeleted,
            Kind::PermissionRevokedAccount,
            Kind::PermissionRevokedWorkspace,
        ] {
            let alice = scope("alice");
            let mut auth = AuthCoordinator::new();
            let mut vault = MemoryVault::default();
            let mut port = ScriptedSessionPort::default();

            block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-1", "a-1", "r-1")))
                .unwrap();
            let ep1 = auth.session_epoch(&alice).unwrap();

            let out = block_on(auth.sign_out(&mut vault, &mut port, &alice, 0, None)).unwrap();
            assert!(matches!(out, SignOutProgress::SignedOut { .. }));
            assert_eq!(auth.session_epoch(&alice), None);

            // Stale errors while signed out are also ignored.
            assert!(!auth.on_session_expired_for_epoch(&alice, ep1));
            assert!(
                auth.on_permission_revoked_for_epoch(&alice, None, ep1)
                    .is_empty()
            );
            assert!(!auth.seal_for_epoch(&alice, None, ep1));

            block_on(auth.complete_sign_in(&mut vault, grant("alice", "s-2", "a-2", "r-2")))
                .unwrap();
            let ep2 = auth.session_epoch(&alice).unwrap();
            assert_ne!(ep2, ep1);
            assert_eq!(auth.access(&alice), AccountAccess::Active);

            // Replaying ep1 errors after re-sign-in is rejected and keeps Active.
            match kind {
                Kind::SessionExpired => {
                    assert!(!auth.on_session_expired_for_epoch(&alice, ep1));
                }
                Kind::AccountDeleted => {
                    assert!(!auth.seal_for_epoch(&alice, None, ep1));
                }
                Kind::PermissionRevokedAccount => {
                    assert!(
                        auth.on_permission_revoked_for_epoch(&alice, None, ep1)
                            .is_empty()
                    );
                }
                Kind::PermissionRevokedWorkspace => {
                    assert!(
                        auth.on_permission_revoked_for_epoch(&alice, Some("ws-1"), ep1)
                            .is_empty()
                    );
                }
            }
            assert_eq!(auth.access(&alice), AccountAccess::Active);
            assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Active);

            // Same error for the current ep2 applies normally.
            match kind {
                Kind::SessionExpired => {
                    assert!(auth.on_session_expired_for_epoch(&alice, ep2));
                    assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired);
                }
                Kind::AccountDeleted => {
                    assert!(auth.seal_for_epoch(&alice, None, ep2));
                    assert_eq!(auth.access(&alice), AccountAccess::Sealed);
                }
                Kind::PermissionRevokedAccount => {
                    let effects = auth.on_permission_revoked_for_epoch(&alice, None, ep2);
                    assert_eq!(effects.len(), 2);
                    assert_eq!(auth.access(&alice), AccountAccess::Sealed);
                }
                Kind::PermissionRevokedWorkspace => {
                    let effects = auth.on_permission_revoked_for_epoch(&alice, Some("ws-1"), ep2);
                    assert_eq!(effects.len(), 2);
                    assert_eq!(auth.access(&alice), AccountAccess::Active);
                    assert_eq!(auth.workspace_access(&alice, "ws-1"), AccountAccess::Sealed);
                }
            }
        }
    }
}

//! Cookie sessions of Web hosts: a check against the session endpoint of the server.

use affine_store::AccountScope;

use super::{
    AccountAccess, AuthCoordinator, AuthEffect, AuthError,
    coordinator::AccountState,
    vault::{AccountCredentials, CredentialVault, StoredCredential, VaultError},
};
use crate::remote::{RefreshAttempt, RefreshCredential, RemoteError, SessionPort};

/// The answer of [`AuthCoordinator::revalidate_cookie_session`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CookieCheck {
    /// The session endpoint answered. `false` when the check sent no request.
    pub answered: bool,
    pub effects: Vec<AuthEffect>,
}

impl AuthCoordinator {
    /// Check the browser cookie session of `scope` with the session endpoint of its server.
    ///
    /// An answer for the same user keeps a live session as it is, without a vault write, and
    /// heals an expired cookie record: a compare-and-swap clears `session_expired` within the
    /// same sign-in, and the account syncs again. A browser cookie without a record signs the
    /// account in, unless another process stored a record during the request. An answer
    /// without the user, or for another user, expires the record that the check read before
    /// its request. Any other failure keeps the account and its local
    /// data. A sealed account, a non-cookie credential, and a revoke whose cleanup waits send
    /// no request. An account that the person signed out, also during the request, leaves this
    /// process. A record that another process changed during the request drops the answer.
    pub async fn revalidate_cookie_session(
        &mut self,
        vault: &mut dyn CredentialVault,
        port: &mut dyn SessionPort,
        scope: &AccountScope,
    ) -> Result<CookieCheck, AuthError> {
        let skipped = |effects| CookieCheck {
            answered: false,
            effects,
        };
        if self.sealed.contains(&(scope.clone(), None))
            || self.pending_local_cleanup(scope).is_some()
        {
            return Ok(skipped(Vec::new()));
        }
        if vault.signed_out(scope).await? {
            return Ok(skipped(self.drop_unsealed_account(scope)));
        }
        let before = match vault.load(scope).await {
            Ok(record) if record.credential != StoredCredential::Cookie => {
                return Ok(skipped(Vec::new()));
            }
            Ok(record) => Some(record),
            Err(VaultError::NotFound | VaultError::Revoked) => None,
            Err(err) => return Err(err.into()),
        };
        let attempt = RefreshAttempt {
            refresh_attempt_id: String::new(),
            credential: RefreshCredential::Cookie,
        };
        // An answer for another user tells that `scope` has no session in this browser.
        let answer = port.refresh(scope, attempt).await.and_then(|grant| {
            if grant.scope == *scope {
                Ok(grant)
            } else {
                Err(RemoteError::SessionExpired)
            }
        });
        if self.sealed.contains(&(scope.clone(), None)) {
            return Ok(skipped(Vec::new()));
        }
        if vault.signed_out(scope).await? {
            return Ok(skipped(self.drop_unsealed_account(scope)));
        }
        let effects = match (answer, before) {
            (Ok(grant), None) => match self.store_sign_in(vault, grant, None).await {
                Err(AuthError::Vault(VaultError::GenerationConflict { .. })) => Vec::new(),
                stored => stored?,
            },
            (Ok(_), Some(record)) => self.settle_cookie_record(vault, record, false).await?,
            (Err(RemoteError::SessionExpired), None) => self.drop_unsealed_account(scope),
            (Err(RemoteError::SessionExpired), Some(record)) => {
                self.settle_cookie_record(vault, record, true).await?
            }
            (Err(err), _) => return Err(err.into()),
        };
        Ok(CookieCheck {
            answered: true,
            effects,
        })
    }

    /// Expire the cookie session of `scope` without a request: the browser cookie names
    /// another account. A stored cookie record keeps the expiry across a restart.
    pub async fn expire_cookie_session(
        &mut self,
        vault: &mut dyn CredentialVault,
        scope: &AccountScope,
    ) -> Result<Vec<AuthEffect>, AuthError> {
        match vault.load(scope).await {
            Ok(record) if record.credential == StoredCredential::Cookie => {
                self.settle_cookie_record(vault, record, true).await
            }
            Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => {
                Ok(if self.on_session_expired(scope) {
                    vec![AuthEffect::StopSync {
                        scope: scope.clone(),
                        workspace_id: None,
                    }]
                } else {
                    Vec::new()
                })
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Forget an account that has no session left in this process. A sealed account stays.
    fn drop_unsealed_account(&mut self, scope: &AccountScope) -> Vec<AuthEffect> {
        if self.sealed.contains(&(scope.clone(), None)) || self.accounts.remove(scope).is_none() {
            return Vec::new();
        }
        vec![AuthEffect::StopSync {
            scope: scope.clone(),
            workspace_id: None,
        }]
    }

    /// Store the answer of a cookie session check in `record` and in the account state. A
    /// record of another sign-in drops the answer.
    async fn settle_cookie_record(
        &mut self,
        vault: &mut dyn CredentialVault,
        mut record: AccountCredentials,
        expired: bool,
    ) -> Result<Vec<AuthEffect>, AuthError> {
        let scope = record.scope.clone();
        let epoch = record.session_epoch;
        // One reread after a conflicting write of another process.
        for _ in 0..2 {
            if record.session_expired == expired {
                break;
            }
            let next = AccountCredentials {
                generation: record.generation.saturating_add(1),
                pending_refresh: None,
                session_expired: expired,
                ..record.clone()
            };
            match vault
                .compare_and_swap(Some(record.generation), next.clone())
                .await
            {
                Ok(()) => record = next,
                Err(VaultError::GenerationConflict { .. }) => match vault.load(&scope).await {
                    Ok(current) if current.session_epoch == epoch => record = current,
                    Ok(_) | Err(VaultError::NotFound | VaultError::Revoked) => {
                        return Ok(Vec::new());
                    }
                    Err(err) => return Err(err.into()),
                },
                Err(err) => return Err(err.into()),
            }
        }
        if record.session_expired != expired {
            return Ok(Vec::new());
        }
        let access = if expired {
            AccountAccess::ReauthRequired
        } else {
            AccountAccess::Active
        };
        let account = self
            .accounts
            .entry(scope.clone())
            .or_insert_with(|| AccountState::new(AccountAccess::SignedOut, None, None, None, None));
        let unchanged = account.access == access
            && account.generation == Some(record.generation)
            && account.session_epoch == Some(epoch);
        account.access = access;
        account.generation = Some(record.generation);
        account.session_epoch = Some(epoch);
        account.access_token = None;
        account.session_id = (!expired).then(|| record.session.id.clone());
        Ok(match (unchanged, expired) {
            (true, _) => Vec::new(),
            (false, false) => vec![AuthEffect::ResumeSync {
                scope,
                access_token: None,
            }],
            (false, true) => vec![AuthEffect::StopSync {
                scope,
                workspace_id: None,
            }],
        })
    }
}

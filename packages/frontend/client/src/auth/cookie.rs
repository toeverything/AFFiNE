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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        auth::vault::VaultFuture,
        remote::{SessionCredentials, SessionGrant},
        test_ports::{MemoryVault, ScriptedSessionPort, block_on, grant, scope},
    };

    /// A vault where another tab writes the record of the account once, between the session
    /// check and its write.
    struct WriteDuringCheck {
        inner: MemoryVault,
        write: Option<Box<dyn FnOnce(&mut AccountCredentials)>>,
    }

    impl CredentialVault for WriteDuringCheck {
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
            if let Some(write) = self.write.take()
                && let Some(record) = self.inner.records.get_mut(&next.scope)
            {
                write(record);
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
        fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
            self.inner.signed_out(scope)
        }
    }

    fn cookie_grant(user: &str) -> SessionGrant {
        SessionGrant {
            credentials: SessionCredentials::Cookie,
            ..grant(user, "", "", "")
        }
    }

    #[test]
    fn a_live_answer_heals_an_expired_record_that_another_tab_wrote_during_the_check() {
        let alice = scope("alice");
        // (case, write of the other tab, access after the check, record stays expired)
        type Write = Box<dyn FnOnce(&mut AccountCredentials)>;
        let cases: [(&str, Write, AccountAccess, bool); 3] = [
            (
                "same sign-in",
                Box::new(|record| record.generation += 1),
                AccountAccess::Active,
                false,
            ),
            (
                "healed already",
                Box::new(|record| {
                    record.generation += 1;
                    record.session_expired = false;
                }),
                AccountAccess::Active,
                false,
            ),
            (
                "new sign-in",
                Box::new(|record| {
                    record.generation += 1;
                    record.session_epoch += 1;
                }),
                AccountAccess::ReauthRequired,
                true,
            ),
        ];
        for (case, write, access, expired) in cases {
            let mut auth = AuthCoordinator::new();
            let mut inner = MemoryVault::default();
            block_on(auth.complete_sign_in(&mut inner, cookie_grant("alice"))).unwrap();
            inner.records.get_mut(&alice).unwrap().session_expired = true;
            let mut auth = AuthCoordinator::new();
            block_on(auth.restore(&mut inner)).unwrap();
            assert_eq!(auth.access(&alice), AccountAccess::ReauthRequired, "{case}");
            let mut vault = WriteDuringCheck {
                inner,
                write: Some(write),
            };
            let mut port = ScriptedSessionPort::default();
            port.refresh_results.push_back(Ok(cookie_grant("alice")));
            let check = block_on(auth.revalidate_cookie_session(&mut vault, &mut port, &alice))
                .expect(case);
            assert!(check.answered, "{case}");
            assert_eq!(auth.access(&alice), access, "{case}");
            let record = &vault.inner.records[&alice];
            assert_eq!(record.session_expired, expired, "{case}");
            if access == AccountAccess::Active {
                assert_eq!(auth.generation(&alice), Some(record.generation), "{case}");
            }
        }
    }
}

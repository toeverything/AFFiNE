//! Account restore, sign-out, auth-effect application, and token refresh for [`Worker`].

use affine_client::{
    auth::{
        AccountAccess, AuthEffect, AuthError, NATIVE_REFRESH_WINDOW_MS, NativeCredential,
        NativeRefresh, SignOutGuard, SignOutProgress, TokenStamp, VaultError, native_access_error,
    },
    remote::RemoteError,
};
use affine_store::AccountScope;
use serde_json::json;

use super::{
    LegacyImport, PeerKey, Worker, access_name, import_legacy_sessions, new_session_epoch, peers,
};

impl Worker {
    /// Import the legacy sessions, then load every stored account. A legacy entry out of reach
    /// keeps the accounts of the vault: they load, and the error still reaches the host, which
    /// sends `Restore` again after the screen lock ends.
    pub(super) async fn restore(&mut self) -> Result<(), AuthError> {
        let imports =
            import_legacy_sessions(&mut self.vault, &mut self.probe, new_session_epoch).await;
        for import in imports.iter().flatten() {
            if let LegacyImport::NeedsSignIn(origin) = import {
                self.emit(json!({ "type": "legacyNeedsSignIn", "origin": origin.as_str() }));
            }
        }
        let effects = match self.auth.restore(&mut self.vault).await {
            Ok(effects) => effects,
            Err(error) => {
                let state = if matches!(error, AuthError::Vault(VaultError::TemporarilyUnavailable))
                {
                    "locked"
                } else {
                    "failed"
                };
                self.emit(json!({ "type": "accountRestore", "state": state }));
                return Err(error);
            }
        };
        // Publish the restored accounts before any refresh can wait for a network response.
        let mut locked = matches!(imports, Err(VaultError::TemporarilyUnavailable));
        for scope in self.auth.visible_accounts() {
            locked |= self.auth.access(&scope) == AccountAccess::VaultLocked;
            self.report_account(&scope, true);
        }
        let state = if locked { "locked" } else { "ready" };
        self.emit(json!({ "type": "accountRestore", "state": state }));
        for effect in effects {
            let AuthEffect::ResumeSync { scope, .. } = effect else {
                continue;
            };
            // An interrupted process can leave a pending attempt even before the token is due.
            let Some(token) = self.auth.native_credential(&scope) else {
                continue;
            };
            let reason = NativeRefresh::BeforeExpiry {
                now_ms: self.now_ms,
                window_ms: NATIVE_REFRESH_WINDOW_MS,
            };
            let needs_refresh = self.auth.has_pending_native_refresh(&scope)
                || token.expires_within(self.now_ms, NATIVE_REFRESH_WINDOW_MS);
            let result = if needs_refresh {
                let result = self
                    .check_refresh(&scope, token.stamp, self.now_ms, reason)
                    .await;
                self.now_ms = (self.clock)().max(self.now_ms);
                Some(result)
            } else {
                None
            };
            if matches!(
                result,
                Some(Err(
                    RemoteError::SessionExpired | RemoteError::AccountDeleted
                ))
            ) {
                self.stop_scope(&scope);
                self.emit_account(&scope);
            } else if let Some(token) = self.auth.native_credential(&scope) {
                self.resume_scope(&scope, Some(&token.access_token), self.now_ms);
            }
        }
        // A damaged entry stays in place. The shell hears which account it is.
        for scope in self.vault.unreadable_accounts().unwrap_or_default() {
            self.emit_scoped("vaultEntryUnreadable", &scope);
        }
        imports.map(drop).map_err(AuthError::Vault)
    }

    fn emit_scoped(&self, kind: &str, scope: &AccountScope) {
        self.emit(json!({
            "type": kind,
            "origin": scope.origin.as_str(),
            "userId": scope.user_id,
        }));
    }

    /// Report a sign-out step. A finished sign-out closes the sockets of the account and stops
    /// sending its access token.
    pub(super) fn report_sign_out(&mut self, scope: &AccountScope, progress: SignOutProgress) {
        let (state, pending) = match progress {
            SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges { pending_count, .. }) => {
                ("blocked", pending_count)
            }
            SignOutProgress::Blocked(SignOutGuard::Clear) => ("blocked", 0),
            SignOutProgress::WaitingForSync { pending_count } => ("waitingForSync", pending_count),
            SignOutProgress::SavingLocalCopy { effects } => {
                self.apply(effects);
                ("savingLocalCopy", 0)
            }
            SignOutProgress::SignedOut { effects } => {
                self.refreshes.remove(scope);
                self.apply(effects);
                let keys: Vec<PeerKey> = self
                    .peers
                    .keys()
                    .filter(|key| key.scope == *scope)
                    .cloned()
                    .collect();
                for key in &keys {
                    if let Some(slot) = self.peers.remove(key) {
                        peers::retire_opaque_link(&slot);
                    }
                    self.sockets.close(key);
                }
                if !keys.is_empty() {
                    self.emit_peer_count();
                }
                if self.bearer.as_ref() == Some(scope) {
                    self.adapter.bind_bearer(None);
                    self.bearer = None;
                }
                ("signedOut", 0)
            }
        };
        self.emit(json!({
            "type": "signOut",
            "origin": scope.origin.as_str(),
            "userId": scope.user_id,
            "state": state,
            "pendingCount": pending,
        }));
    }

    pub(super) fn apply(&mut self, effects: Vec<AuthEffect>) {
        for effect in effects {
            match effect {
                AuthEffect::ResumeSync {
                    scope,
                    access_token,
                } => {
                    if let Some(token) = access_token.clone() {
                        self.adapter.bind_bearer(Some((scope.clone(), token)));
                        self.bearer = Some(scope.clone());
                    }
                    self.resume_scope(&scope, access_token.as_deref(), self.now_ms);
                    self.emit_account(&scope);
                }
                AuthEffect::StopSync {
                    scope,
                    workspace_id,
                }
                | AuthEffect::Seal {
                    scope,
                    workspace_id,
                } => {
                    self.set_scope_opaque_links_enabled(&scope, workspace_id.as_deref(), false);
                    // A workspace reports its own access, so a sealed workspace of an active
                    // account never reads as active.
                    let access = match workspace_id.as_deref() {
                        Some(workspace_id) => self.auth.workspace_access(&scope, workspace_id),
                        None => self.auth.access(&scope),
                    };
                    self.emit(json!({
                        "type": "accessChanged",
                        "origin": scope.origin.as_str(),
                        "userId": scope.user_id,
                        "workspaceId": workspace_id,
                        "access": access_name(access),
                    }));
                }
                AuthEffect::SaveLocalCopy { scope } => self.emit_scoped("saveLocalCopy", &scope),
                AuthEffect::DiscardUnsynced { scope } => {
                    self.emit_scoped("discardUnsynced", &scope);
                }
            }
        }
    }

    /// Send the access token of `scope` with the next scoped requests. The adapter keeps one
    /// token, so an operation on another account than the last one rebinds it first.
    pub(super) fn bind_account(&mut self, scope: &AccountScope) {
        let token = self
            .auth
            .access_token(scope)
            .map(|token| (scope.clone(), token.to_owned()));
        self.bearer = token.as_ref().map(|(scope, _)| scope.clone());
        self.adapter.bind_bearer(token);
    }

    pub(super) async fn refresh(&mut self, scope: &AccountScope) -> Result<(), AuthError> {
        let token = self.cached_token(scope)?;
        self.renew(scope, token.stamp, self.now_ms, NativeRefresh::Rejected)
            .await?;
        Ok(())
    }

    fn cached_token(&self, scope: &AccountScope) -> Result<NativeCredential, RemoteError> {
        self.auth
            .native_credential(scope)
            .ok_or_else(|| native_access_error(self.auth.access(scope)))
    }

    pub(super) async fn preflight(
        &mut self,
        scope: &AccountScope,
        now_ms: i64,
    ) -> Result<NativeCredential, RemoteError> {
        let token = self.cached_token(scope)?;
        if !token.expires_within(now_ms, NATIVE_REFRESH_WINDOW_MS)
            && !self.auth.has_pending_native_refresh(scope)
        {
            return Ok(token);
        }
        let reason = NativeRefresh::BeforeExpiry {
            now_ms,
            window_ms: NATIVE_REFRESH_WINDOW_MS,
        };
        match self.renew(scope, token.stamp, now_ms, reason).await {
            Err(RemoteError::TransientNetwork | RemoteError::RateLimited { .. })
                if !token.expires_within((self.clock)().max(now_ms), 0) =>
            {
                Ok(token)
            }
            result => result,
        }
    }

    async fn check_refresh(
        &mut self,
        scope: &AccountScope,
        observed: TokenStamp,
        now_ms: i64,
        reason: NativeRefresh,
    ) -> Result<NativeCredential, RemoteError> {
        self.adapter.set_now_ms(now_ms);
        let adapter = &mut self.adapter;
        self.refreshes
            .refresh(
                &mut self.auth,
                &mut self.vault,
                async |scope, attempt| adapter.refresh_native_checked(scope, attempt).await,
                (scope, observed, reason, now_ms),
                self.clock,
            )
            .await
    }

    pub(super) async fn renew(
        &mut self,
        scope: &AccountScope,
        observed: TokenStamp,
        now_ms: i64,
        reason: NativeRefresh,
    ) -> Result<NativeCredential, RemoteError> {
        let previous = self.auth.native_credential(scope).map(|token| token.stamp);
        let result = self.check_refresh(scope, observed, now_ms, reason).await;
        self.now_ms = (self.clock)().max(self.now_ms);
        match &result {
            Ok(token) if previous != Some(token.stamp) => {
                self.apply(vec![AuthEffect::ResumeSync {
                    scope: scope.clone(),
                    access_token: Some(token.access_token.clone()),
                }]);
            }
            Err(RemoteError::SessionExpired | RemoteError::AccountDeleted)
                if previous.is_some() =>
            {
                self.stop_scope(scope);
                self.emit_account(scope);
            }
            _ => {}
        }
        result
    }
}

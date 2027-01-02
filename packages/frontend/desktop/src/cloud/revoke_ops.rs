//! Guarded device revocation (`RevokeCurrentDevice` and `RevokeAllDevices`) for Desktop cloud.

use affine_client::auth::{
    AccountAccess, AuthEffect, AuthError, SignOutChoice, SignOutGuard, SignOutProgress,
};
use affine_store::AccountScope;
use ui::Context;

use super::{
    CloudDialog,
    account_ops::{
        DeferredAccountAction, format_account_security_error, format_revoke_error, services_mut,
    },
    controller::DesktopCloud,
};
use crate::DesktopShellView;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DesktopSignOutMode {
    SignOut,
    RevokeCurrentDevice,
    RevokeAllDevices,
}

/// Monotonic write/snapshot state across all workspaces, documents, editor queues, and pending
/// blobs of one account. Used to detect new writes arriving during `SavingLocalCopy` even when
/// older updates are acknowledged concurrently and keep `pending_count` numerically unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingWriteSnapshot {
    pub pending_count: usize,
    pub doc_revisions: Vec<(String, u64)>,
    pub pending_blobs: Vec<String>,
    pub editor_fingerprint: u64,
}

impl PendingWriteSnapshot {
    pub fn has_new_writes_since(&self, before: &Self) -> bool {
        if self.pending_count > before.pending_count {
            return true;
        }
        if self.editor_fingerprint != 0 && self.editor_fingerprint != before.editor_fingerprint {
            return true;
        }
        if self.doc_revisions.iter().any(|(key, rev)| {
            before
                .doc_revisions
                .iter()
                .find(|(k, _)| k == key)
                .is_none_or(|(_, prev)| rev > prev)
        }) {
            return true;
        }
        self.pending_blobs
            .iter()
            .any(|blob| !before.pending_blobs.contains(blob))
    }
}

impl DesktopCloud {
    pub(super) async fn finish_pending_revoke_cleanup(
        &mut self,
        scope: &AccountScope,
        now_ms: i64,
    ) -> anyhow::Result<bool> {
        let Some(pending) = self.coordinator.pending_local_cleanup(scope) else {
            return Ok(false);
        };
        if let Some(SignOutProgress::SignedOut { effects }) = self
            .coordinator
            .retry_local_cleanup(self.vault.as_mut(), scope, pending.epoch)
            .await?
        {
            self.stop_migration(scope, true).await;
            self.accounts.remove(scope);
            self.clear_sealed_for_scope(scope);
            self.apply_effects(effects, now_ms).await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn revoke_guarded_sessions(
        &mut self,
        scope: &AccountScope,
        expected_epoch: Option<u64>,
        choice: Option<SignOutChoice>,
        now_ms: i64,
        all_devices: bool,
    ) -> Result<SignOutProgress, String> {
        if let Some(expected) = expected_epoch
            && self.coordinator.session_epoch(scope) != Some(expected)
        {
            return Err(AuthError::InvalidStep.to_string());
        }
        let before = self
            .host
            .pending_write_snapshot(scope)
            .await
            .map_err(|err| err.to_string())?;
        let initial = {
            let services = services_mut(&mut self.services)
                .map_err(|err| format_account_security_error(&err))?;
            if all_devices {
                self.coordinator
                    .revoke_all_sessions(
                        self.vault.as_mut(),
                        services,
                        scope,
                        before.pending_count,
                        choice,
                    )
                    .await
            } else {
                self.coordinator
                    .revoke_current_session(
                        self.vault.as_mut(),
                        services,
                        scope,
                        before.pending_count,
                        choice,
                    )
                    .await
            }
        };
        let progress = match initial {
            Ok(p) => p,
            Err(err) => {
                return Err(self
                    .handle_revoke_error(scope, err, all_devices, now_ms)
                    .await);
            }
        };
        let progress = match progress {
            SignOutProgress::SavingLocalCopy { effects } => {
                let completed = async {
                    self.apply_effects(effects, now_ms)
                        .await
                        .map_err(|err| err.to_string())?;
                    let after = self
                        .host
                        .pending_write_snapshot(scope)
                        .await
                        .map_err(|err| err.to_string())?;
                    let new_pending = if after.has_new_writes_since(&before) {
                        after.pending_count.max(1)
                    } else {
                        0
                    };
                    let services = services_mut(&mut self.services)
                        .map_err(|err| format_account_security_error(&err))?;
                    let done = if all_devices {
                        self.coordinator
                            .complete_local_copy_revoke_all_sessions(
                                self.vault.as_mut(),
                                services,
                                scope,
                                new_pending,
                            )
                            .await
                    } else {
                        self.coordinator
                            .complete_local_copy_revoke_current_session(
                                self.vault.as_mut(),
                                services,
                                scope,
                                new_pending,
                            )
                            .await
                    };
                    match done {
                        Ok(p) => Ok(p),
                        Err(err) => Err(self
                            .handle_revoke_error(scope, err, all_devices, now_ms)
                            .await),
                    }
                }
                .await;
                match completed {
                    Ok(p) => p,
                    Err(err) => {
                        self.coordinator.cancel_pending_sign_out(scope);
                        return Err(err);
                    }
                }
            }
            p => p,
        };
        if let SignOutProgress::SignedOut { effects } = &progress {
            self.stop_migration(scope, true).await;
            self.accounts.remove(scope);
            self.clear_sealed_for_scope(scope);
            self.apply_effects(effects.clone(), now_ms)
                .await
                .map_err(|err| err.to_string())?;
        }
        Ok(progress)
    }

    async fn handle_revoke_error(
        &mut self,
        scope: &AccountScope,
        err: AuthError,
        all_devices: bool,
        now_ms: i64,
    ) -> String {
        if let AuthError::Remote(
            ref remote @ (affine_client::remote::RemoteError::SessionExpired
            | affine_client::remote::RemoteError::AccountDeleted),
        ) = err
        {
            let _ = self
                .on_remote_error(scope, None, remote.clone(), now_ms)
                .await;
        } else if self.coordinator.pending_local_cleanup(scope).is_some() {
            let _ = self
                .host
                .apply_account_effect(
                    AuthEffect::StopSync {
                        scope: scope.clone(),
                        workspace_id: None,
                    },
                    now_ms,
                )
                .await;
        }
        match err {
            AuthError::Remote(ref r) => format_revoke_error(r, all_devices),
            other => other.to_string(),
        }
    }
}

impl DesktopShellView {
    /// Revoke every active device session for `scope`, deferring if a background read holds the
    /// cloud runtime. Also permits retrying pending local vault cleanup after a prior remote revoke.
    pub fn request_revoke_all_sessions(
        &mut self,
        scope: AccountScope,
        expected_epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.request_guarded_revoke(scope, expected_epoch, true, cx);
    }

    pub(super) fn request_guarded_revoke(
        &mut self,
        scope: AccountScope,
        expected_epoch: Option<u64>,
        all_devices: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(expected) = expected_epoch
            && self.cloud.session_epochs.get(&scope).copied() != Some(expected)
        {
            return;
        }
        let cleanup_pending = self.cloud.pending_local_cleanup.contains_key(&scope);
        if !self.cloud_available()
            || (self.cloud.access(&scope) != AccountAccess::Active && !cleanup_pending)
            || (self.cloud.account_security.get(&scope))
                .is_some_and(|state| state.revoking_session_id.is_some() || state.revoking_all)
        {
            return;
        }
        let pinned_epoch =
            expected_epoch.or_else(|| self.cloud.session_epochs.get(&scope).copied());
        if self.cloud_runtime.is_some() {
            self.run_guarded_device_revoke(scope, pinned_epoch, None, all_devices, cx);
            return;
        }
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        if !self.cloud.background_read {
            let locale = self.state.locale();
            state.sessions_error =
                Some(affine_i18n::Key::SettingsCloudErrBusy.t(locale).to_owned());
            cx.notify();
            return;
        }
        let generation = self.cloud.auth_generation(&scope);
        let action = if all_devices {
            DeferredAccountAction::RevokeAllSessions {
                generation,
                session_epoch: pinned_epoch,
            }
        } else {
            DeferredAccountAction::RevokeCurrentSession {
                generation,
                session_epoch: pinned_epoch,
            }
        };
        if self.defer_account_action(scope.clone(), action) {
            let state = self.cloud.account_security.entry(scope).or_default();
            state.revoking_all = true;
            state.sessions_error = None;
        }
        cx.notify();
    }

    pub(crate) fn revoke_all_cloud_sessions(
        &mut self,
        scope: AccountScope,
        session_epoch: Option<u64>,
        choice: Option<SignOutChoice>,
        cx: &mut Context<Self>,
    ) {
        self.run_guarded_device_revoke(scope, session_epoch, choice, true, cx);
    }

    pub(crate) fn revoke_current_cloud_session(
        &mut self,
        scope: AccountScope,
        session_epoch: Option<u64>,
        choice: Option<SignOutChoice>,
        cx: &mut Context<Self>,
    ) {
        self.run_guarded_device_revoke(scope, session_epoch, choice, false, cx);
    }

    fn run_guarded_device_revoke(
        &mut self,
        scope: AccountScope,
        session_epoch: Option<u64>,
        choice: Option<SignOutChoice>,
        all_devices: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        let mode = if all_devices {
            DesktopSignOutMode::RevokeAllDevices
        } else {
            DesktopSignOutMode::RevokeCurrentDevice
        };
        let is_waiting_retry = matches!(
            &self.cloud.dialog,
            Some(CloudDialog::SignOut {
                scope: waiting,
                choice: Some(SignOutChoice::WaitUntilSynced),
                mode: dialog_mode,
                session_epoch: pinned,
                ..
            }) if waiting == &scope && *dialog_mode == mode && *pinned == session_epoch
        );
        #[cfg(target_arch = "wasm32")]
        let web_ready = self.begin_web_sign_out(&scope, choice, cx);
        #[cfg(not(target_arch = "wasm32"))]
        let web_ready = true;
        if self.cloud_runtime.is_none() || !web_ready {
            if is_waiting_retry {
                let retry_scope = scope.clone();
                let retry = self.cloud_retry(cx, move |this, cx| {
                    this.run_guarded_device_revoke(
                        retry_scope,
                        session_epoch,
                        None,
                        all_devices,
                        cx,
                    );
                });
                self.cloud.sign_out_retry_task = Some(retry);
            } else {
                let msg = affine_i18n::Key::SettingsCloudErrBusy
                    .t(self.state.locale())
                    .to_owned();
                if self.cloud.dialog.is_some() {
                    self.cloud.error = Some(msg.clone());
                }
                self.cloud
                    .account_security
                    .entry(scope)
                    .or_default()
                    .sessions_error = Some(msg);
                cx.notify();
            }
            return;
        }
        self.cloud.pending_cancel_sign_out.remove(&scope);
        let expected_generation = self.cloud.auth_generation(&scope);
        let (now_ms, task_scope) = (self.cloud_now_ms(), scope.clone());
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        state.revoking_all = true;
        state.sessions_error = None;
        cx.notify();
        let cb_scope = scope.clone();
        if let Some(task) = self.dispatch_cloud(
            async move |cloud| {
                Ok(cloud
                    .revoke_guarded_sessions(&task_scope, session_epoch, choice, now_ms, all_devices)
                    .await)
            },
            move |this, result, cx| {
                this.cloud.sign_out_retry_task = None;
                if let Some(sec) = this.cloud.account_security.get_mut(&cb_scope) {
                    sec.revoking_all = false;
                }
                match result {
                    Ok(SignOutProgress::Blocked(SignOutGuard::UnsyncedChanges {
                        pending_count,
                        ..
                    })) => {
                        this.cloud.dialog = Some(CloudDialog::SignOut {
                            scope: cb_scope,
                            pending_count,
                            choice: None,
                            mode,
                            session_epoch,
                        });
                    }
                    Ok(SignOutProgress::WaitingForSync { pending_count }) => {
                        this.cloud.dialog = Some(CloudDialog::SignOut {
                            scope: cb_scope.clone(),
                            pending_count,
                            choice: Some(SignOutChoice::WaitUntilSynced),
                            mode,
                            session_epoch,
                        });
                        let retry = this.cloud_retry(cx, move |this, cx| {
                            if matches!(&this.cloud.dialog, Some(CloudDialog::SignOut {
                                scope: waiting,
                                choice: Some(SignOutChoice::WaitUntilSynced),
                                mode: dialog_mode,
                                session_epoch: pinned,
                                ..
                            }) if waiting == &cb_scope && *dialog_mode == mode && *pinned == session_epoch)
                            {
                                this.run_guarded_device_revoke(
                                    cb_scope,
                                    session_epoch,
                                    None,
                                    all_devices,
                                    cx,
                                );
                            }
                        });
                        this.cloud.sign_out_retry_task = Some(retry);
                    }
                    Ok(SignOutProgress::SignedOut { .. }) => {
                        this.forget_cloud_workspace(|last| last.scope == cb_scope);
                        this.cloud.web_sign_out_committed = true;
                        this.cloud.dialog = None;
                        this.cloud.workspace_error = None;
                        this.cloud.account_security.remove(&cb_scope);
                        this.clear_cloud_workspace_names_for_scope(&cb_scope, cx);
                        this.collab.history_recovery.clear();
                        this.stop_enable_cloud(&cb_scope, AccountAccess::SignedOut);
                    }
                    Ok(_) => {}
                    Err(message) => {
                        let access = this.cloud.access(&cb_scope);
                        if matches!(access, AccountAccess::ReauthRequired | AccountAccess::Sealed) {
                            this.stop_enable_cloud(&cb_scope, access);
                        }
                        if access == AccountAccess::Sealed {
                            this.clear_cloud_workspace_names_for_scope(&cb_scope, cx);
                            this.forget_cloud_workspace(|last| last.scope == cb_scope);
                        }
                        let cleanup = this.cloud.pending_local_cleanup.contains_key(&cb_scope);
                        if this.cloud.dialog.is_some()
                            || access == AccountAccess::ReauthRequired
                            || cleanup
                        {
                            this.cloud.error = Some(message.clone());
                        }
                        if (access == AccountAccess::Active
                            || access == AccountAccess::ReauthRequired
                            || cleanup)
                            && this.cloud.auth_generation(&cb_scope) == expected_generation
                        {
                            this.cloud
                                .account_security
                                .entry(cb_scope)
                                .or_default()
                                .sessions_error = Some(message);
                        }
                    }
                }
                cx.notify();
            },
            cx,
        ) {
            task.detach();
        } else if let Some(sec) = self.cloud.account_security.get_mut(&scope) {
            sec.revoking_all = false;
        }
    }
}

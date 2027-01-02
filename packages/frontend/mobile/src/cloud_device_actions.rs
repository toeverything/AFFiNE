//! Active device session listing and revocation actions for the `Account` sheet.

use affine_client::{
    AccountAccess, AuthEffect, AuthError, ClientError, SignOutChoice, auth::SignOutProgress,
    remote::RemoteError,
};
use affine_i18n::Key;
use affine_store::AccountScope;

use crate::{
    cloud_actions::HostCheckout,
    state::{
        MobileAppState, MobileSheet, PendingDeviceRevokeTarget, PendingSignOutKind,
        PendingWaitForSyncSignOut, WorkspaceData, format_client_error, format_revoke_auth_error,
        is_current_device_session, workspace_account_scope,
    },
    views::MobileShellView,
};

fn scope_edit_fingerprint(
    state: &MobileAppState,
    scope: &AccountScope,
) -> Vec<(String, usize, u64)> {
    let mut out = Vec::new();
    for ws in &state.workspace_store {
        if workspace_account_scope(ws).as_ref() != Some(scope) || !ws.summary.is_cloud {
            continue;
        }
        let pending = crate::state::workspace_pending_updates(ws);
        let clock_sum = ws
            .docs()
            .iter()
            .fold(0_u64, |acc, d| acc.wrapping_add(d.clock));
        out.push((ws.summary.id.clone(), pending, clock_sum));
    }
    out
}

impl MobileShellView {
    pub(crate) fn refresh_account_sessions_action(
        &mut self,
        scope: AccountScope,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let auth_epoch = self.state.cloud.session_epoch_for(&scope);
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        cx.spawn(async move |view, cx| {
            let sessions = match checkout.as_mut() {
                Some(host) => Some(host.account_sessions(&scope).await),
                None => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.finish_cloud_request(req_gen);
                match sessions {
                    Some(Ok(list))
                        if shell.state.cloud.effective_access(&scope) == AccountAccess::Active
                            && shell.state.cloud.session_epoch_for(&scope) == auth_epoch =>
                    {
                        shell.state.cloud.active_sessions.insert(scope, list);
                    }
                    Some(Err(ref err)) => {
                        let now_ms = shell.now_ms(cx);
                        shell
                            .state
                            .forward_remote_auth_error(&scope, auth_epoch, None, err, now_ms);
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn perform_device_a11y_action(
        &mut self,
        node_id: &str,
        _now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        match node_id {
            "mobile.sheet.account.device_revoke_cancel" => {
                self.state.cloud.pending_device_revoke.take().is_some()
            }
            "mobile.sheet.account.device_revoke_confirm" => self.confirm_device_revoke_action(cx),
            "mobile.sheet.account.devices_sign_out_all" => {
                self.trigger_revoke_all_devices_action(cx)
            }
            _ => {
                let Some(idx_str) = node_id.strip_prefix("mobile.sheet.account.device_sign_out.")
                else {
                    return false;
                };
                let Ok(idx) = idx_str.parse::<usize>() else {
                    return false;
                };
                self.trigger_device_sign_out_by_index(idx, cx)
            }
        }
    }

    pub(crate) fn trigger_device_sign_out_by_index(
        &mut self,
        idx: usize,
        _cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        let fallback = Key::MobileShellDeviceFallbackName.t(self.state.locale());
        self.state.cloud.trigger_device_sign_out_row(idx, fallback)
    }

    pub(crate) fn trigger_revoke_all_devices_action(
        &mut self,
        _cx: &mut ui::Context<Self>,
    ) -> bool {
        self.state.cloud.trigger_revoke_all_devices()
    }

    pub(crate) fn confirm_device_revoke_action(&mut self, cx: &mut ui::Context<Self>) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        let Some(pending) = self.state.cloud.pending_device_revoke.take() else {
            return false;
        };
        let Some(info) = self.state.cloud.active_account_info().cloned() else {
            return false;
        };
        if pending.scope != info.scope
            || pending.session_epoch != self.state.cloud.session_epoch_for(&info.scope)
        {
            return false;
        }
        match pending.target {
            PendingDeviceRevokeTarget::Single {
                session_id,
                is_current,
                ..
            } => {
                let Some(sess) = self
                    .state
                    .cloud
                    .active_sessions
                    .get(&info.scope)
                    .and_then(|list| list.iter().find(|s| s.id == session_id))
                else {
                    return false;
                };
                if is_current
                    || is_current_device_session(
                        sess,
                        self.state.cloud.auth.session_id(&info.scope),
                    )
                {
                    self.request_guarded_revoke_action(
                        &info.scope,
                        pending.session_epoch,
                        PendingSignOutKind::RevokeCurrentDevice,
                        cx,
                    );
                    return true;
                }
                if !self.state.cloud.device_revoke_supported || self.cloud_host.is_none() {
                    return false;
                }
                self.execute_device_revoke(info.scope, session_id, cx);
                true
            }
            PendingDeviceRevokeTarget::All => {
                let has_multiple = self
                    .state
                    .cloud
                    .active_sessions
                    .get(&info.scope)
                    .is_some_and(|list| list.len() > 1);
                if !self.state.cloud.device_revoke_all_supported || !has_multiple {
                    return false;
                }
                self.request_guarded_revoke_action(
                    &info.scope,
                    pending.session_epoch,
                    PendingSignOutKind::RevokeAllDevices,
                    cx,
                );
                true
            }
        }
    }

    pub(crate) fn request_guarded_revoke_action(
        &mut self,
        scope: &AccountScope,
        session_epoch: Option<u64>,
        kind: PendingSignOutKind,
        cx: &mut ui::Context<Self>,
    ) {
        self.state.cloud.pending_device_revoke = None;
        let now_ms = self.now_ms(cx);
        let pending_count = self.state.pending_updates_for_scope(scope);
        let access = self.state.cloud.effective_access(scope);
        let cleanup_pending = self
            .state
            .cloud
            .pending_revoke_all_cleanup
            .contains_key(scope);
        if (pending_count == 0 || cleanup_pending)
            && access != AccountAccess::Sealed
            && access != AccountAccess::SignedOut
            && self.cloud_host.is_some()
        {
            self.spawn_guarded_revoke_sessions(
                scope.clone(),
                session_epoch,
                pending_count,
                None,
                kind,
                now_ms,
                cx,
            );
            return;
        }
        self.state.request_guarded_revoke_sessions(
            scope,
            session_epoch,
            kind,
            pending_count,
            now_ms,
        );
    }

    pub(crate) fn resolve_guarded_revoke_choice_action(
        &mut self,
        scope: AccountScope,
        session_epoch: Option<u64>,
        pending_count: usize,
        choice: SignOutChoice,
        kind: PendingSignOutKind,
        now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) {
        if self.state.cloud.session_epoch_for(&scope) != session_epoch {
            self.state.cloud.clear_pending_sign_out_prompt();
            self.state.close_sheet(now_ms);
            return;
        }
        if self.cloud_host.is_some()
            && self.state.cloud.effective_access(&scope) != AccountAccess::SignedOut
        {
            self.spawn_guarded_revoke_sessions(
                scope,
                session_epoch,
                pending_count,
                Some(choice),
                kind,
                now_ms,
                cx,
            );
            return;
        }
        if matches!(choice, SignOutChoice::WaitUntilSynced) {
            self.state.cloud.clear_pending_sign_out_prompt();
            self.state.close_sheet(now_ms);
        } else {
            let locale = self.state.locale();
            self.state.cloud.sign_out_error =
                Some(Key::CloudSignInServerError.t(locale).to_owned());
        }
    }

    /// Resume a `WaitUntilSynced` sign-out or revoke flow once the account is active, every cloud
    /// workspace is synced without auth/error interruption, and pending updates reach 0.
    pub fn maybe_resume_waiting_sign_out(&mut self, cx: &mut ui::Context<Self>) -> bool {
        let Some(waiting) = self.state.cloud.pending_wait_for_sync_sign_out.clone() else {
            return false;
        };
        let access = self.state.cloud.effective_access(&waiting.scope);
        if matches!(access, AccountAccess::Sealed | AccountAccess::SignedOut)
            || !self.state.cloud.accounts.contains_key(&waiting.scope)
            || self.state.cloud.session_epoch_for(&waiting.scope) != waiting.session_epoch
        {
            self.state
                .cloud
                .cancel_waiting_sign_out_for_scope(&waiting.scope);
            return false;
        }
        let has_unsynced_workspace = self.state.workspace_store.iter().any(|ws| {
            workspace_account_scope(ws).as_ref() == Some(&waiting.scope)
                && ws.summary.is_cloud
                && !matches!(ws.sync_status, affine_client::WorkspaceSyncStatus::Synced)
        });
        if access != AccountAccess::Active
            || has_unsynced_workspace
            || self.state.pending_updates_for_scope(&waiting.scope) > 0
            || self.state.cloud.cloud_request_in_flight
            || self.cloud_host.is_none()
        {
            return false;
        }
        let now_ms = self.now_ms(cx);
        let prev_error = self.state.cloud.sign_out_error.clone();
        let started = match waiting.kind {
            PendingSignOutKind::SignOut => self.spawn_sign_out(waiting.scope, 0, None, now_ms, cx),
            PendingSignOutKind::RevokeCurrentDevice | PendingSignOutKind::RevokeAllDevices => self
                .spawn_guarded_revoke_sessions(
                    waiting.scope,
                    waiting.session_epoch,
                    0,
                    None,
                    waiting.kind,
                    now_ms,
                    cx,
                ),
        };
        if !started {
            self.state.cloud.sign_out_error = prev_error;
        }
        started
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_guarded_revoke_sessions(
        &mut self,
        scope: AccountScope,
        expected_epoch: Option<u64>,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        kind: PendingSignOutKind,
        now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        let all_devices = kind == PendingSignOutKind::RevokeAllDevices;
        let locale = self.state.locale();
        let Some(shared) = self.cloud_host.clone() else {
            let locale = self.state.locale();
            self.state.cloud.sign_out_error =
                Some(Key::CloudSignInServerError.t(locale).to_owned());
            return false;
        };
        if self.state.cloud.session_epoch_for(&scope) != expected_epoch {
            self.state.cloud.clear_pending_sign_out_prompt();
            self.state.close_sheet(now_ms);
            return false;
        }
        let cleanup_pending = self
            .state
            .cloud
            .pending_revoke_all_cleanup
            .contains_key(&scope);
        let live_pending = self.state.pending_updates_for_scope(&scope);
        if !cleanup_pending && pending_count == 0 && live_pending > 0 {
            self.state.request_guarded_revoke_sessions(
                &scope,
                expected_epoch,
                kind,
                live_pending,
                now_ms,
            );
            return false;
        }
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            let locale = self.state.locale();
            self.state.cloud.sign_out_error = Some(Key::SettingsCloudErrBusy.t(locale).to_owned());
            return false;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            let locale = self.state.locale();
            self.state.cloud.sign_out_error = Some(Key::SettingsCloudErrBusy.t(locale).to_owned());
            return false;
        };
        // Only clear prompt and waiting sign-out state once the async request owns the host.
        self.state.cloud.clear_pending_sign_out_prompt();
        if self
            .state
            .cloud
            .pending_wait_for_sync_sign_out
            .as_ref()
            .is_some_and(|w| w.scope == scope)
        {
            self.state.cloud.pending_wait_for_sync_sign_out = None;
        }
        self.state.cloud.sign_out_error = None;
        let mut auth = self.state.cloud.checkout_auth();

        cx.spawn(async move |view, cx| {
            enum RevokeOutcome {
                Progress(SignOutProgress),
                LocalCopiesSavedThenSignedOut(Vec<WorkspaceData>, SignOutProgress),
                Err(String, Option<RemoteError>),
            }
            let outcome = match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                None => RevokeOutcome::Err(Key::CloudSignInServerError.t(locale).to_owned(), None),
                Some((port, vault)) => {
                    let initial = if all_devices {
                        auth.revoke_all_sessions(vault, port, &scope, pending_count, choice)
                            .await
                    } else {
                        auth.revoke_current_session(vault, port, &scope, pending_count, choice)
                            .await
                    };
                    match initial {
                        Err(err) => {
                            let remote = match &err {
                                AuthError::Remote(r) => Some(r.clone()),
                                _ => None,
                            };
                            RevokeOutcome::Err(
                                format_revoke_auth_error(&err, now_ms as i64, locale, all_devices),
                                remote,
                            )
                        }
                        Ok(SignOutProgress::SavingLocalCopy { effects }) => {
                            let should_save = effects.iter().any(|e| {
                                matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == scope)
                            });
                            let snapshot = view.update(cx, |shell, _| {
                                let fp = scope_edit_fingerprint(&shell.state, &scope);
                                if !should_save {
                                    return (Vec::new(), fp, true);
                                }
                                if let Some((cached_scope, cached_fp, cached_copies)) =
                                    &shell.state.cloud.saved_local_copy_cache
                                    && cached_scope == &scope
                                    && cached_fp == &fp
                                {
                                    return (cached_copies.clone(), fp, true);
                                }
                                (shell.state.build_local_copies_for_scope(&scope), fp, false)
                            });
                            let (copies, pre_fp, already_persisted) = match snapshot {
                                Ok(triple) => triple,
                                Err(_) => {
                                    auth.cancel_pending_sign_out(&scope);
                                    drop(checkout);
                                    let _ = view.update(cx, |shell, cx| {
                                        shell.state.cloud.return_auth(auth);
                                        shell.state.cloud.finish_cloud_request(req_gen);
                                        let locale = shell.state.locale();
                                        shell.state.cloud.sign_out_error = Some(
                                            Key::CloudDialogLocalCopyFailed.t(locale).to_owned(),
                                        );
                                        cx.notify();
                                    });
                                    return;
                                }
                            };
                            let persist_res = if should_save && !already_persisted {
                                match checkout.as_mut() {
                                    Some(host) => host.persist_local_copy(&scope, &copies).await,
                                    None => {
                                        Err(Key::CloudDialogLocalCopyFailed.t(locale).to_owned())
                                    }
                                }
                            } else {
                                Ok(())
                            };
                            match persist_res {
                                Err(msg) => {
                                    auth.cancel_pending_sign_out(&scope);
                                    RevokeOutcome::Err(msg, None)
                                }
                                Ok(()) => {
                                    let new_pending = view
                                        .update(cx, |shell, _| {
                                            if should_save && !already_persisted {
                                                shell.state.cloud.saved_local_copy_cache = Some((
                                                    scope.clone(),
                                                    pre_fp.clone(),
                                                    copies.clone(),
                                                ));
                                            }
                                            let post_fp =
                                                scope_edit_fingerprint(&shell.state, &scope);
                                            if post_fp != pre_fp {
                                                shell.state.pending_updates_for_scope(&scope).max(1)
                                            } else {
                                                0
                                            }
                                        })
                                        .unwrap_or(1);
                                    match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                                        None => {
                                            auth.cancel_pending_sign_out(&scope);
                                            RevokeOutcome::Err(
                                                Key::CloudSignInServerError.t(locale).to_owned(),
                                                None,
                                            )
                                        }
                                        Some((port, vault)) => {
                                            let completed = if all_devices {
                                                auth.complete_local_copy_revoke_all_sessions(
                                                    vault,
                                                    port,
                                                    &scope,
                                                    new_pending,
                                                )
                                                .await
                                            } else {
                                                auth.complete_local_copy_revoke_current_session(
                                                    vault,
                                                    port,
                                                    &scope,
                                                    new_pending,
                                                )
                                                .await
                                            };
                                            match completed {
                                                Ok(
                                                    progress @ SignOutProgress::SignedOut { .. },
                                                ) => RevokeOutcome::LocalCopiesSavedThenSignedOut(
                                                    copies, progress,
                                                ),
                                                Ok(progress) => RevokeOutcome::Progress(progress),
                                                Err(err) => {
                                                    let remote = match &err {
                                                        AuthError::Remote(r) => Some(r.clone()),
                                                        _ => None,
                                                    };
                                                    RevokeOutcome::Err(
                                                        format_revoke_auth_error(
                                                            &err,
                                                            now_ms as i64,
                                                            locale,
                                                            all_devices,
                                                        ),
                                                        remote,
                                                    )
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Ok(progress) => RevokeOutcome::Progress(progress),
                    }
                }
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let cleanup_pending = auth.pending_local_cleanup(&scope).is_some();
                let needs_reauth = auth.access(&scope) == AccountAccess::ReauthRequired;
                shell.state.cloud.return_auth(auth);
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                if (cleanup_pending || needs_reauth)
                    && shell.state.cloud.session_epoch_for(&scope) == expected_epoch
                {
                    shell.state.mark_account_reauth_required(&scope);
                }
                if let RevokeOutcome::Err(_, Some(ref remote_err)) = outcome {
                    shell.state.forward_remote_auth_error(
                        &scope,
                        expected_epoch,
                        None,
                        remote_err,
                        now_ms,
                    );
                }
                match outcome {
                    RevokeOutcome::LocalCopiesSavedThenSignedOut(
                        copies,
                        SignOutProgress::SignedOut { .. },
                    ) => {
                        shell.state.insert_local_copies(copies);
                        shell
                            .state
                            .remove_account_and_cloud_workspaces(&scope, false, now_ms);
                        if is_current {
                            shell.state.close_sheet(now_ms);
                        }
                    }
                    RevokeOutcome::Progress(SignOutProgress::SignedOut { .. }) => {
                        if let Some((cached_scope, cached_fp, copies)) =
                            shell.state.cloud.saved_local_copy_cache.take()
                        {
                            if cached_scope == scope {
                                shell.state.insert_local_copies(copies);
                            } else {
                                shell.state.cloud.saved_local_copy_cache =
                                    Some((cached_scope, cached_fp, copies));
                            }
                        }
                        shell
                            .state
                            .remove_account_and_cloud_workspaces(&scope, false, now_ms);
                        if is_current {
                            shell.state.close_sheet(now_ms);
                        }
                    }
                    RevokeOutcome::Progress(SignOutProgress::Blocked(guard)) if is_current => {
                        shell.state.cloud.pending_sign_out_scope = Some(scope);
                        shell.state.cloud.pending_sign_out_guard = Some(guard);
                        shell.state.cloud.pending_sign_out_kind = kind;
                        shell.state.cloud.pending_sign_out_epoch = expected_epoch;
                        let trigger = if all_devices {
                            Some("mobile.sheet.account.devices_sign_out_all")
                        } else {
                            Some("mobile.sheet.account.sign_out_btn")
                        };
                        shell
                            .state
                            .open_sheet_from(MobileSheet::ConfirmSignOut, trigger, now_ms);
                    }
                    RevokeOutcome::Progress(SignOutProgress::WaitingForSync { .. })
                        if is_current =>
                    {
                        shell.state.cloud.pending_wait_for_sync_sign_out =
                            Some(PendingWaitForSyncSignOut {
                                scope,
                                session_epoch: expected_epoch,
                                kind,
                            });
                        shell.state.close_sheet(now_ms);
                    }
                    RevokeOutcome::Err(msg, _) if is_current => {
                        shell.state.cloud.sign_out_error = Some(msg);
                        if (pending_count > 0 || cleanup_pending)
                            && shell.state.cloud.effective_access(&scope) != AccountAccess::Sealed
                        {
                            shell.state.cloud.pending_sign_out_scope = Some(scope);
                            shell.state.cloud.pending_sign_out_guard =
                                Some(affine_client::AuthCoordinator::sign_out_guard(
                                    pending_count.max(1),
                                ));
                            shell.state.cloud.pending_sign_out_kind = kind;
                            shell.state.cloud.pending_sign_out_epoch = expected_epoch;
                        }
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    fn execute_device_revoke(
        &mut self,
        scope: AccountScope,
        session_id: String,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let locale = self.state.locale();
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let auth_epoch = self.state.cloud.session_epoch_for(&scope);
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        cx.spawn(async move |view, cx| {
            let mut err_msg = None;
            let mut auth_err = None;
            let mut revoked = false;
            match checkout.as_mut() {
                None => err_msg = Some(Key::CloudSignInServerError.t(locale).to_owned()),
                Some(host) => match host.revoke_account_session(&scope, &session_id).await {
                    Ok(()) => revoked = true,
                    Err(err) => {
                        err_msg = Some(format_client_error(
                            &ClientError::Remote(err.clone()),
                            locale,
                        ));
                        auth_err = Some(err);
                    }
                },
            }
            let refreshed = match (revoked, checkout.as_mut()) {
                (true, Some(host)) => match host.account_sessions(&scope).await {
                    Ok(list) => Some(list),
                    Err(err) => {
                        auth_err = Some(err);
                        None
                    }
                },
                _ => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.finish_device_revoke_result(
                    &scope,
                    &session_id,
                    req_gen,
                    revoked,
                    refreshed,
                    err_msg,
                );
                if let Some(ref err) = auth_err {
                    let now_ms = shell.now_ms(cx);
                    shell
                        .state
                        .forward_remote_auth_error(&scope, auth_epoch, None, err, now_ms);
                }
                cx.notify();
            });
        })
        .detach();
    }
}

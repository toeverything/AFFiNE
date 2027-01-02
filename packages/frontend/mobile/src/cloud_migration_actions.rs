//! Async `cx.spawn` drivers for two-phase `SavingLocalCopy` sign-out, full-chain
//! `EnableCloud` (`Local -> Preparing -> PendingConfirmation -> Copying -> Switching -> Cloud`),
//! and remote cloud workspace creation.

use std::collections::BTreeMap;

use affine_client::{
    AccountAccess, AuthEffect, AuthError, EnableCloud, EnableCloudPhase, SignInStep, SignOutChoice,
    SwitchCommit, auth::SignOutProgress, remote::RemoteError,
};
use affine_i18n::Key;
use affine_store::{AccountScope, CanonicalOrigin};

use crate::{
    MobileShellView,
    cloud_actions::HostCheckout,
    cloud_source::{CopyStore, sample_copy_source},
    state::{
        LocalWorkspaceCopySource, MobileOAuthProvider, MobileSheet, PendingSignOutKind,
        PendingWaitForSyncSignOut, WorkspaceData, apply_enable_cloud_prepare_outcome,
        build_copy_source, complete_saving_local_copy_sign_out_on_host,
        drive_enable_cloud_fenced_switch, drive_enable_cloud_initial_copy, format_auth_error,
        format_client_error, poll_enable_cloud_switch_step, prepare_and_create_on_host,
    },
};

enum EnableCloudRunOutcome {
    AwaitingCandidateSelection(Option<(Vec<String>, BTreeMap<String, String>)>),
    Committed(SwitchCommit),
    Cancelled,
    Err(String),
}

impl MobileShellView {
    pub(crate) fn perform_async_cloud_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        let now_ms = self.now_ms(cx);
        match (self.state.active_sheet, node_id) {
            (MobileSheet::SignIn, "mobile.sheet.sign_in.oauth.google") => {
                self.trigger_oauth_sign_in(MobileOAuthProvider::Google, cx);
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.oauth.github") => {
                self.trigger_oauth_sign_in(MobileOAuthProvider::GitHub, cx);
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.oauth.apple") => {
                self.trigger_oauth_sign_in(MobileOAuthProvider::Apple, cx);
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.oauth.oidc") => {
                self.trigger_oauth_sign_in(MobileOAuthProvider::Oidc, cx);
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.continue_btn") => {
                self.submit_email_action(cx);
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.submit_btn") => {
                let is_captcha = matches!(
                    self.state.cloud.sign_in_flow.as_ref().map(|f| f.step()),
                    Some(SignInStep::SolvingCaptcha { .. })
                );
                if is_captcha {
                    self.submit_captcha_action(cx);
                } else {
                    self.submit_sign_in_secret_action(cx);
                }
                true
            }
            (MobileSheet::SignIn, "mobile.sheet.sign_in.resend_btn") => {
                if self
                    .state
                    .cloud
                    .resend_cooldown_secs(now_ms as i64)
                    .is_some()
                {
                    return false;
                }
                match self.state.cloud.sign_in_flow.as_ref().map(|f| f.step()) {
                    Some(SignInStep::WaitingMagicLink { .. }) => {
                        self.resend_magic_link_action(cx);
                        true
                    }
                    Some(SignInStep::EnteringCode { .. }) => {
                        self.resend_code_action(cx);
                        true
                    }
                    _ => false,
                }
            }
            (MobileSheet::AddServer, "mobile.sheet.add_server.connect_btn") => {
                self.submit_add_server_action(cx);
                true
            }
            (MobileSheet::Account, "mobile.sheet.account.sign_out_btn") => {
                self.state.cloud.pending_device_revoke = None;
                if let Some(info) = self.state.cloud.active_account_info().cloned() {
                    let pending = self.state.pending_updates_for_scope(&info.scope);
                    self.request_sign_out_action(&info.scope, pending, cx);
                    return true;
                }
                false
            }
            (MobileSheet::Account, id)
                if id == "mobile.sheet.account.device_revoke_cancel"
                    || id == "mobile.sheet.account.device_revoke_confirm"
                    || id == "mobile.sheet.account.devices_sign_out_all"
                    || id.starts_with("mobile.sheet.account.device_sign_out.") =>
            {
                self.perform_device_a11y_action(id, now_ms, cx)
            }
            (MobileSheet::ConfirmSignOut, "mobile.sheet.sign_out.wait_btn") => {
                self.resolve_sign_out_choice_action(SignOutChoice::WaitUntilSynced, cx);
                true
            }
            (MobileSheet::ConfirmSignOut, "mobile.sheet.sign_out.save_local_btn") => {
                self.resolve_sign_out_choice_action(SignOutChoice::SaveLocalCopyThenSignOut, cx);
                true
            }
            (MobileSheet::ConfirmSignOut, "mobile.sheet.sign_out.discard_btn") => {
                self.resolve_sign_out_choice_action(SignOutChoice::DiscardUnsyncedAndSignOut, cx);
                true
            }
            (MobileSheet::EnableCloud, "mobile.sheet.enable_cloud.start_btn") => {
                self.start_enable_cloud_migration_action(cx);
                true
            }
            (MobileSheet::EnableCloud, "mobile.sheet.enable_cloud.adopt_btn") => {
                self.adopt_enable_cloud_candidate_action(cx);
                true
            }
            (MobileSheet::EnableCloud, "mobile.sheet.enable_cloud.cancel_btn") => {
                self.cancel_enable_cloud_migration_action(cx);
                true
            }
            (MobileSheet::WorkspaceSelector, id)
                if id.starts_with("mobile.sheet.ws.new_cloud.") =>
            {
                let Some(server_id) = id.strip_prefix("mobile.sheet.ws.new_cloud.") else {
                    return false;
                };
                if let Some(scope) = self
                    .state
                    .cloud
                    .accounts
                    .values()
                    .find(|a| {
                        a.server_id == server_id
                            && self.state.cloud.effective_access(&a.scope) == AccountAccess::Active
                    })
                    .map(|a| a.scope.clone())
                {
                    self.new_cloud_workspace_action(&scope, cx);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    pub(crate) fn request_sign_out_action(
        &mut self,
        scope: &AccountScope,
        pending_count: usize,
        cx: &mut ui::Context<Self>,
    ) {
        self.state.cloud.pending_device_revoke = None;
        let now_ms = self.now_ms(cx);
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
            self.spawn_sign_out(scope.clone(), pending_count, None, now_ms, cx);
            return;
        }
        self.state.request_sign_out(scope, pending_count, now_ms);
    }

    pub(crate) fn resolve_sign_out_choice_action(
        &mut self,
        choice: SignOutChoice,
        cx: &mut ui::Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        if let Some(scope) = self.state.cloud.pending_sign_out_scope.clone()
            && self.state.cloud.effective_access(&scope) != AccountAccess::SignedOut
            && self.cloud_host.is_some()
        {
            let pending_count = match self.state.cloud.pending_sign_out_guard {
                Some(affine_client::SignOutGuard::UnsyncedChanges { pending_count, .. }) => {
                    pending_count
                }
                _ => self.state.pending_updates_for_scope(&scope),
            };
            let kind = self.state.cloud.pending_sign_out_kind;
            let session_epoch = self.state.cloud.pending_sign_out_epoch;
            match kind {
                PendingSignOutKind::RevokeAllDevices | PendingSignOutKind::RevokeCurrentDevice => {
                    self.resolve_guarded_revoke_choice_action(
                        scope,
                        session_epoch,
                        pending_count,
                        choice,
                        kind,
                        now_ms,
                        cx,
                    );
                }
                PendingSignOutKind::SignOut => {
                    if self.state.cloud.session_epoch_for(&scope) != session_epoch {
                        self.state.cloud.clear_pending_sign_out_prompt();
                        self.state.close_sheet(now_ms);
                        return;
                    }
                    self.spawn_sign_out(scope, pending_count, Some(choice), now_ms, cx);
                }
            }
            return;
        }
        self.state.resolve_sign_out_choice(choice, now_ms);
    }

    pub(crate) fn spawn_sign_out(
        &mut self,
        scope: AccountScope,
        pending_count: usize,
        choice: Option<SignOutChoice>,
        now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        let locale = self.state.locale();
        let session_epoch = self.state.cloud.session_epoch_for(&scope);
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.clear_pending_sign_out_prompt();
            self.state.remove_account_and_cloud_workspaces(
                &scope,
                matches!(choice, Some(SignOutChoice::SaveLocalCopyThenSignOut)),
                now_ms,
            );
            self.state.close_sheet(now_ms);
            return true;
        };
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            self.state.cloud.sign_out_error =
                Some(Key::SettingsCloudErrBusy.t(self.state.locale()).to_owned());
            return false;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.sign_out_error =
                Some(Key::SettingsCloudErrBusy.t(self.state.locale()).to_owned());
            return false;
        };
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
            enum SignOutOutcome {
                Progress(SignOutProgress),
                LocalCopiesSavedThenSignedOut(Vec<WorkspaceData>, SignOutProgress),
                Err(String, Option<RemoteError>),
            }
            let outcome = match checkout.as_mut().and_then(|h| h.session_and_vault()) {
                None => SignOutOutcome::Err(Key::CloudSignInServerError.t(locale).to_owned(), None),
                Some((port, vault)) => {
                    let res = if let Some(pending) = auth.pending_local_cleanup(&scope) {
                        auth.retry_local_cleanup(vault, &scope, pending.epoch)
                            .await
                            .and_then(|opt| opt.ok_or(affine_client::AuthError::InvalidStep))
                    } else {
                        auth.sign_out(vault, port, &scope, pending_count, choice)
                            .await
                    };
                    match res {
                        Err(err) => {
                            let remote = match &err {
                                AuthError::Remote(r) => Some(r.clone()),
                                _ => None,
                            };
                            SignOutOutcome::Err(
                                format_auth_error(&err, now_ms as i64, locale),
                                remote,
                            )
                        }
                        Ok(SignOutProgress::SavingLocalCopy { effects }) => {
                            let should_save = effects.iter().any(|e| {
                                matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == scope)
                            });
                            let copies = if should_save {
                                match view.update(cx, |shell, _| {
                                    shell.state.build_local_copies_for_scope(&scope)
                                }) {
                                    Ok(copies) => copies,
                                    Err(_) => {
                                        auth.cancel_pending_sign_out(&scope);
                                        drop(checkout);
                                        let _ = view.update(cx, |shell, cx| {
                                            shell.state.cloud.return_auth(auth);
                                            shell.state.cloud.finish_cloud_request(req_gen);
                                            let locale = shell.state.locale();
                                            shell.state.cloud.sign_out_error = Some(
                                                Key::CloudDialogLocalCopyFailed
                                                    .t(locale)
                                                    .to_owned(),
                                            );
                                            cx.notify();
                                        });
                                        return;
                                    }
                                }
                            } else {
                                Vec::new()
                            };
                            let res = match checkout.as_mut() {
                                Some(host) => {
                                    complete_saving_local_copy_sign_out_on_host(
                                        &mut auth,
                                        host,
                                        &scope,
                                        &effects,
                                        copies,
                                        now_ms as i64,
                                        locale,
                                    )
                                    .await
                                }
                                None => {
                                    auth.cancel_pending_sign_out(&scope);
                                    Err((
                                        Key::CloudDialogLocalCopyFailed.t(locale).to_owned(),
                                        None,
                                    ))
                                }
                            };
                            match res {
                                Ok((saved_copies, final_progress)) => {
                                    SignOutOutcome::LocalCopiesSavedThenSignedOut(
                                        saved_copies,
                                        final_progress,
                                    )
                                }
                                Err((msg, remote)) => {
                                    auth.cancel_pending_sign_out(&scope);
                                    SignOutOutcome::Err(msg, remote)
                                }
                            }
                        }
                        Ok(progress) => SignOutOutcome::Progress(progress),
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
                    && shell.state.cloud.session_epoch_for(&scope) == session_epoch
                {
                    shell.state.mark_account_reauth_required(&scope);
                }
                if let SignOutOutcome::Err(_, Some(ref remote_err)) = outcome {
                    shell.state.forward_remote_auth_error(
                        &scope,
                        session_epoch,
                        None,
                        remote_err,
                        now_ms,
                    );
                }
                match outcome {
                    SignOutOutcome::LocalCopiesSavedThenSignedOut(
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
                    SignOutOutcome::Progress(SignOutProgress::SignedOut { effects }) => {
                        let save_local = effects.iter().any(
                            |e| matches!(e, AuthEffect::SaveLocalCopy { scope: s } if *s == scope),
                        );
                        shell
                            .state
                            .remove_account_and_cloud_workspaces(&scope, save_local, now_ms);
                        if is_current {
                            shell.state.close_sheet(now_ms);
                        }
                    }
                    SignOutOutcome::Progress(SignOutProgress::Blocked(guard)) if is_current => {
                        shell.state.cloud.pending_sign_out_scope = Some(scope);
                        shell.state.cloud.pending_sign_out_guard = Some(guard);
                        shell.state.cloud.pending_sign_out_kind = PendingSignOutKind::SignOut;
                        shell.state.cloud.pending_sign_out_epoch = session_epoch;
                        shell.state.open_sheet_from(
                            MobileSheet::ConfirmSignOut,
                            Some("mobile.sheet.account.sign_out_btn"),
                            now_ms,
                        );
                    }
                    SignOutOutcome::Progress(SignOutProgress::WaitingForSync { .. })
                        if is_current =>
                    {
                        shell.state.cloud.pending_wait_for_sync_sign_out =
                            Some(PendingWaitForSyncSignOut {
                                scope,
                                session_epoch,
                                kind: PendingSignOutKind::SignOut,
                            });
                        shell.state.close_sheet(now_ms);
                    }
                    SignOutOutcome::Err(msg, _) if is_current => {
                        shell.state.cloud.sign_out_error = Some(msg);
                        if (pending_count > 0 || cleanup_pending)
                            && shell.state.cloud.effective_access(&scope) != AccountAccess::Sealed
                        {
                            shell.state.cloud.pending_sign_out_scope = Some(scope);
                            shell.state.cloud.pending_sign_out_guard =
                                Some(affine_client::AuthCoordinator::sign_out_guard(
                                    pending_count.max(1),
                                ));
                            shell.state.cloud.pending_sign_out_kind = PendingSignOutKind::SignOut;
                            shell.state.cloud.pending_sign_out_epoch = session_epoch;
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

    pub(crate) fn start_enable_cloud_migration_action(&mut self, cx: &mut ui::Context<Self>) {
        self.drive_enable_cloud_pipeline(true, cx);
    }

    pub(crate) fn adopt_enable_cloud_candidate_action(&mut self, cx: &mut ui::Context<Self>) {
        let locale = self.state.locale();
        let Some(candidate) = self
            .state
            .cloud
            .enable_cloud_selected_candidate
            .clone()
            .or_else(|| self.state.cloud.enable_cloud_candidates.first().cloned())
        else {
            return;
        };
        let Some(ec) = self.state.cloud.enable_cloud.as_mut() else {
            return;
        };
        match ec.adopt(&candidate) {
            Ok(()) => {
                self.state.cloud.enable_cloud_candidates.clear();
                self.state.cloud.enable_cloud_error = None;
                self.drive_enable_cloud_pipeline(false, cx);
            }
            Err(err) => {
                self.state.cloud.enable_cloud_error = Some(format_client_error(&err, locale));
            }
        }
    }

    pub(crate) fn cancel_enable_cloud_migration_action(&mut self, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        self.state.cloud.bump_cloud_generation();
        if let Some(mut ec) = self.state.cloud.enable_cloud.take() {
            let mut source = build_copy_source(&self.state, &ec.snapshot().local_workspace_id);
            self.state.cloud.clear_enable_cloud_state();
            self.state.close_sheet(now_ms);
            cx.spawn(async move |_view, _cx| {
                let _ = ec.cancel(&mut source).await;
            })
            .detach();
        } else {
            // The running switch lifts the write fence when it stops, so a commit that lands
            // after this request still matches the local workspace.
            self.state.cloud.enable_cloud_cancel_requested = true;
            self.state.close_sheet(now_ms);
        }
    }

    fn drive_enable_cloud_pipeline(&mut self, run_prepare: bool, cx: &mut ui::Context<Self>) {
        let now_ms = self.now_ms(cx);
        let locale = self.state.locale();
        let active_scope = self.state.cloud.active_account.clone();
        let Some(shared) = self.cloud_host.clone() else {
            self.state.cloud.enable_cloud_error = Some(
                Key::CloudEnableCloudFailed
                    .t(self.state.locale())
                    .to_owned(),
            );
            return;
        };
        let Some(ec_ref) = self.state.cloud.enable_cloud.as_ref() else {
            self.state.cloud.enable_cloud_error = Some(
                Key::CloudEnableCloudFailed
                    .t(self.state.locale())
                    .to_owned(),
            );
            return;
        };
        let local_ws_id = ec_ref.snapshot().local_workspace_id.clone();
        let mut source = build_copy_source(&self.state, &local_ws_id);
        // Hold the store from the start: a switch to another workspace detaches this one.
        let held_store = self.copy_store(&local_ws_id);
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            self.state.cloud.enable_cloud_error =
                Some(Key::SettingsCloudErrBusy.t(self.state.locale()).to_owned());
            return;
        };
        let Some(mut ec) = self.state.cloud.enable_cloud.take() else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        self.state.cloud.enable_cloud_cancel_requested = false;

        cx.spawn(async move |view, cx| {
            let run_outcome = run_enable_cloud_steps(
                &mut ec,
                &mut checkout,
                &mut source,
                &local_ws_id,
                held_store.as_ref(),
                active_scope.as_ref(),
                locale,
                now_ms as i64,
                run_prepare,
                &view,
                cx,
            )
            .await;
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                let is_current = shell.state.cloud.finish_cloud_request(req_gen);
                let cancel_requested = shell.state.cloud.enable_cloud_cancel_requested;
                if let EnableCloudRunOutcome::Committed(commit) = run_outcome {
                    shell
                        .state
                        .apply_enable_cloud_commit_and_select(commit, now_ms);
                    cx.notify();
                    return;
                }
                if cancel_requested || matches!(run_outcome, EnableCloudRunOutcome::Cancelled) {
                    shell.state.cloud.clear_enable_cloud_state();
                    shell.state.close_sheet(now_ms);
                    cx.notify();
                    return;
                }
                match run_outcome {
                    EnableCloudRunOutcome::Committed(_) => {}
                    EnableCloudRunOutcome::AwaitingCandidateSelection(cands) if is_current => {
                        shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
                        if shell.state.cloud.enable_cloud.is_none() {
                            shell.state.cloud.enable_cloud = Some(ec);
                        }
                        let _ = apply_enable_cloud_prepare_outcome(&mut shell.state, Ok(cands));
                    }
                    EnableCloudRunOutcome::Err(msg) if is_current => {
                        shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
                        shell.state.cloud.local_write_fenced_ws_id = None;
                        if shell.state.cloud.enable_cloud.is_none() {
                            shell.state.cloud.enable_cloud = Some(ec);
                        }
                        let _ = apply_enable_cloud_prepare_outcome(&mut shell.state, Err(msg));
                    }
                    EnableCloudRunOutcome::Err(_) => {
                        shell.state.cloud.local_write_fenced_ws_id = None;
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_enable_cloud_steps(
    ec: &mut EnableCloud,
    checkout: &mut HostCheckout,
    source: &mut LocalWorkspaceCopySource,
    local_ws_id: &str,
    held_store: Option<&CopyStore>,
    active_scope: Option<&AccountScope>,
    locale: crate::Locale,
    now_ms: i64,
    run_prepare: bool,
    view: &ui::WeakEntity<MobileShellView>,
    cx: &mut ui::AsyncApp,
) -> EnableCloudRunOutcome {
    let Some(host) = checkout.as_mut() else {
        return EnableCloudRunOutcome::Err(Key::CloudEnableCloudFailed.t(locale).to_owned());
    };
    if run_prepare
        && matches!(
            ec.phase(),
            EnableCloudPhase::Local
                | EnableCloudPhase::Preparing
                | EnableCloudPhase::PendingConfirmation
        )
    {
        match prepare_and_create_on_host(ec, host, source, active_scope, locale).await {
            Ok(Some(cands)) => {
                return EnableCloudRunOutcome::AwaitingCandidateSelection(Some(cands));
            }
            Ok(None) => {}
            Err(msg) => return EnableCloudRunOutcome::Err(msg),
        }
    }
    let cancel_after_prepare = view
        .update(cx, |shell, _| {
            shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
            shell.state.cloud.enable_cloud_cancel_requested
        })
        .unwrap_or(true);
    if cancel_after_prepare {
        let _ = ec.cancel(source).await;
        return EnableCloudRunOutcome::Cancelled;
    }
    if matches!(ec.phase(), EnableCloudPhase::Copying) {
        if let Err(msg) =
            sample_copy_source(view, cx, source, local_ws_id, held_store, now_ms).await
        {
            return EnableCloudRunOutcome::Err(msg);
        }
        if let Err(msg) = drive_enable_cloud_initial_copy(ec, host, source, locale, now_ms).await {
            return EnableCloudRunOutcome::Err(msg);
        }
    }
    if matches!(ec.phase(), EnableCloudPhase::CatchingUp) {
        let cancel_before_fence = view
            .update(cx, |shell, cx| {
                if shell.state.cloud.enable_cloud_cancel_requested {
                    return true;
                }
                shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
                shell.state.cloud.local_write_fenced_ws_id = Some(local_ws_id.to_string());
                cx.notify();
                false
            })
            .unwrap_or(true);
        if cancel_before_fence {
            let _ = ec.cancel(source).await;
            return EnableCloudRunOutcome::Cancelled;
        }
        // Sample again under the fence: the switch checks the target against this copy.
        if let Err(msg) =
            sample_copy_source(view, cx, source, local_ws_id, held_store, now_ms).await
        {
            return EnableCloudRunOutcome::Err(msg);
        }
        if let Err(msg) = drive_enable_cloud_fenced_switch(ec, host, source, locale, now_ms).await {
            if matches!(ec.phase(), EnableCloudPhase::Switching) {
                let _ = ec.release_switch(source).await;
            }
            return EnableCloudRunOutcome::Err(msg);
        }
    } else if matches!(ec.phase(), EnableCloudPhase::Switching) {
        let cancel_or_refresh = view
            .update(cx, |shell, cx| {
                if shell.state.cloud.enable_cloud_cancel_requested {
                    return true;
                }
                shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
                shell.state.cloud.local_write_fenced_ws_id = Some(local_ws_id.to_string());
                cx.notify();
                false
            })
            .unwrap_or(true);
        if cancel_or_refresh {
            let _ = ec.cancel(source).await;
            return EnableCloudRunOutcome::Cancelled;
        }
        if let Err(msg) =
            sample_copy_source(view, cx, source, local_ws_id, held_store, now_ms).await
        {
            let _ = ec.release_switch(source).await;
            return EnableCloudRunOutcome::Err(msg);
        }
    }
    let cancelled = view
        .update(cx, |shell, cx| {
            shell.state.cloud.enable_cloud_snapshot = Some(ec.snapshot());
            cx.notify();
            shell.state.cloud.enable_cloud_cancel_requested
        })
        .unwrap_or(true);
    if cancelled {
        let _ = ec.cancel(source).await;
        return EnableCloudRunOutcome::Cancelled;
    }
    let scope = active_scope.cloned().or_else(|| {
        let snap = ec.snapshot();
        CanonicalOrigin::parse(&snap.origin)
            .ok()
            .map(|origin| AccountScope {
                origin,
                user_id: snap.user_id,
            })
    });
    let Some(scope) = scope else {
        if matches!(ec.phase(), EnableCloudPhase::Switching) {
            let _ = ec.release_switch(source).await;
        }
        return EnableCloudRunOutcome::Err(Key::CloudEnableCloudFailed.t(locale).to_owned());
    };
    const MAX_SWITCH_POLLS: usize = 32;
    for _ in 0..MAX_SWITCH_POLLS {
        if !matches!(ec.phase(), EnableCloudPhase::Switching) {
            break;
        }
        let cancelled = view
            .update(cx, |shell, _| {
                shell.state.cloud.enable_cloud_cancel_requested
            })
            .unwrap_or(true);
        if cancelled {
            let _ = ec.cancel(source).await;
            return EnableCloudRunOutcome::Cancelled;
        }
        match poll_enable_cloud_switch_step(ec, host, source, &scope, locale).await {
            Ok(Some(commit)) => {
                // The cloud workspace switch is already committed; releasing the local write
                // fence is best-effort cleanup and must not discard the committed result.
                let _ = ec.release_after_commit(source).await;
                return EnableCloudRunOutcome::Committed(commit);
            }
            Ok(None) => continue,
            Err(msg) => {
                if matches!(ec.phase(), EnableCloudPhase::Switching) {
                    let _ = ec.release_switch(source).await;
                }
                return EnableCloudRunOutcome::Err(msg);
            }
        }
    }
    if matches!(ec.phase(), EnableCloudPhase::Switching) {
        let _ = ec.release_switch(source).await;
        return EnableCloudRunOutcome::Err(Key::CloudEnableCloudFailed.t(locale).to_owned());
    }
    EnableCloudRunOutcome::Err(Key::CloudEnableCloudFailed.t(locale).to_owned())
}

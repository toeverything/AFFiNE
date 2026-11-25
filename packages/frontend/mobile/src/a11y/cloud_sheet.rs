//! Cloud auth, server add, Account, 3-choice ConfirmSignOut, and EnableCloud sheet a11y nodes.

use crate::state::{MobileAppState, MobileSheet};
use affine_client::AccessibilityRole;
use affine_i18n::Key;
use ui_i18n::Locale;

pub(super) fn append_cloud_sheet_a11y_nodes(
    state: &MobileAppState,
    locale: Locale,
    intro_nodes: &mut Vec<(String, AccessibilityRole, String, f32)>,
    cols: &mut Vec<Vec<(String, String, bool, f32)>>,
) -> Vec<String> {
    let mut disabled = Vec::new();
    match state.active_sheet {
        MobileSheet::SignIn => {
            let sign_in_busy =
                state.cloud.native_sign_in_busy || state.cloud.cloud_request_in_flight;
            let mut rows: Vec<(String, String, bool, f32)> = state
                .cloud
                .registry
                .list()
                .iter()
                .map(|e| {
                    (
                        format!("mobile.sheet.sign_in.server.{}", e.id),
                        e.base_url.clone(),
                        e.id == state.cloud.selected_server_id,
                        44.0,
                    )
                })
                .collect();
            if state.cloud.can_add_self_hosted() {
                rows.push((
                    "mobile.sheet.sign_in.add_server_btn".to_string(),
                    Key::MobileShellAddSelfHostedServer.t(locale).to_string(),
                    false,
                    44.0,
                ));
            }
            let step = state
                .cloud
                .sign_in_step()
                .cloned()
                .unwrap_or(affine_client::SignInStep::Idle);
            match step {
                affine_client::SignInStep::EnteringPassword { .. } => {
                    intro_nodes.push((
                        "mobile.sheet.sign_in.password_field".to_string(),
                        AccessibilityRole::TextField,
                        Key::MobileShellPasswordPlaceholder.t(locale).to_string(),
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.toggle_password_btn".to_string(),
                        if state.cloud.sign_in_password_visible {
                            Key::MobileAuthHidePasswordLabel.t(locale)
                        } else {
                            Key::MobileAuthShowPasswordLabel.t(locale)
                        }
                        .to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.forgot_password_btn".to_string(),
                        Key::MobileAuthForgotPasswordCode.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.change_email_btn".to_string(),
                        Key::MobileShellUseAnotherEmail.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.submit_btn".to_string(),
                        Key::MobileShellSignInSubmit.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    if sign_in_busy {
                        disabled.push("mobile.sheet.sign_in.forgot_password_btn".to_string());
                        disabled.push("mobile.sheet.sign_in.submit_btn".to_string());
                    }
                }
                affine_client::SignInStep::EnteringCode { .. } => {
                    intro_nodes.push((
                        "mobile.sheet.sign_in.code_field".to_string(),
                        AccessibilityRole::TextField,
                        Key::MobileShellVerificationCodePlaceholder
                            .t(locale)
                            .to_string(),
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.change_email_btn".to_string(),
                        Key::MobileShellUseAnotherEmail.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.submit_btn".to_string(),
                        Key::MobileShellVerifyCodeSubmit.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.resend_btn".to_string(),
                        Key::MobileShellResendCodeAction.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    if sign_in_busy {
                        disabled.push("mobile.sheet.sign_in.submit_btn".to_string());
                        disabled.push("mobile.sheet.sign_in.resend_btn".to_string());
                    }
                }
                affine_client::SignInStep::WaitingMagicLink { .. } => {
                    rows.push((
                        "mobile.sheet.sign_in.change_email_btn".to_string(),
                        Key::MobileShellUseAnotherEmail.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.resend_btn".to_string(),
                        Key::MobileShellResendCodeAction.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    if sign_in_busy {
                        disabled.push("mobile.sheet.sign_in.resend_btn".to_string());
                    }
                }
                affine_client::SignInStep::SolvingCaptcha { .. } => {
                    intro_nodes.push((
                        "mobile.sheet.sign_in.captcha_field".to_string(),
                        AccessibilityRole::TextField,
                        Key::MobileShellCaptchaPlaceholder.t(locale).to_string(),
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.change_email_btn".to_string(),
                        Key::MobileShellUseAnotherEmail.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.submit_btn".to_string(),
                        Key::MobileShellVerifyCodeSubmit.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    if sign_in_busy {
                        disabled.push("mobile.sheet.sign_in.submit_btn".to_string());
                    }
                }
                _ => {
                    for p in state.cloud.resolve_oauth_providers() {
                        let id = format!("mobile.sheet.sign_in.oauth.{}", p.id());
                        if sign_in_busy {
                            disabled.push(id.clone());
                        }
                        rows.push((id, p.label().to_string(), false, 44.0));
                    }
                    intro_nodes.push((
                        "mobile.sheet.sign_in.email_field".to_string(),
                        AccessibilityRole::TextField,
                        Key::MobileShellEmailPlaceholder.t(locale).to_string(),
                        44.0,
                    ));
                    rows.push((
                        "mobile.sheet.sign_in.continue_btn".to_string(),
                        Key::MobileShellContinueWithEmail.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                    if sign_in_busy {
                        disabled.push("mobile.sheet.sign_in.continue_btn".to_string());
                    }
                }
            }
            cols.push(rows);
        }
        MobileSheet::AddServer => {
            intro_nodes.push((
                "mobile.sheet.add_server.url_field".to_string(),
                AccessibilityRole::TextField,
                Key::MobileShellServerUrlPlaceholder.t(locale).to_string(),
                44.0,
            ));
            cols.push(vec![
                (
                    "mobile.sheet.add_server.back_btn".to_string(),
                    Key::MobileShellBackLabel.t(locale).to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.sheet.add_server.connect_btn".to_string(),
                    Key::MobileShellServerAddAction.t(locale).to_string(),
                    false,
                    44.0,
                ),
            ]);
        }
        MobileSheet::Account => {
            let mut rows = Vec::new();
            if let Some(info) = state.cloud.active_account_info() {
                if let Some(sessions) = state
                    .cloud
                    .active_sessions
                    .get(&info.scope)
                    .filter(|s| !s.is_empty())
                {
                    let current_sid = state.cloud.auth.session_id(&info.scope);
                    for (idx, sess) in sessions.iter().enumerate() {
                        let is_curr = crate::state::is_current_device_session(sess, current_sid);
                        if is_curr || state.cloud.device_revoke_supported {
                            let id = crate::state::device_sign_out_btn_id(idx);
                            if state.cloud.cloud_request_in_flight {
                                disabled.push(id.clone());
                            }
                            rows.push((
                                id,
                                Key::MobileShellDeviceSignOutLabel.t(locale).to_string(),
                                false,
                                44.0,
                            ));
                        }
                    }
                    if sessions.len() > 1 && state.cloud.device_revoke_all_supported {
                        let id = "mobile.sheet.account.devices_sign_out_all".to_string();
                        if state.cloud.cloud_request_in_flight {
                            disabled.push(id.clone());
                        }
                        rows.push((
                            id,
                            Key::MobileShellDeviceSignOutAllLabel.t(locale).to_string(),
                            false,
                            44.0,
                        ));
                    }
                    if state.cloud.pending_device_revoke_for(&info.scope).is_some() {
                        for (id, label) in [
                            (
                                "mobile.sheet.account.device_revoke_cancel",
                                Key::MobileShellCancelLabel.t(locale),
                            ),
                            (
                                "mobile.sheet.account.device_revoke_confirm",
                                Key::MobileShellDeviceSignOutLabel.t(locale),
                            ),
                        ] {
                            let id = id.to_string();
                            if state.cloud.cloud_request_in_flight {
                                disabled.push(id.clone());
                            }
                            rows.push((id, label.to_string(), false, 44.0));
                        }
                    }
                }
                if state.cloud.effective_access(&info.scope)
                    == affine_client::AccountAccess::ReauthRequired
                {
                    rows.push((
                        "mobile.sheet.account.reauth_btn".to_string(),
                        Key::MobileShellSignInToResume.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                }
                if !state.active_workspace().summary.is_cloud
                    && state.cloud.effective_access(&info.scope)
                        == affine_client::AccountAccess::Active
                {
                    rows.push((
                        "mobile.sheet.account.enable_cloud_btn".to_string(),
                        Key::MobileShellEnableCloudStart.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                }
                rows.push((
                    "mobile.sheet.account.sign_out_btn".to_string(),
                    Key::MobileShellSignOutLabel.t(locale).to_string(),
                    false,
                    44.0,
                ));
            } else {
                rows.push((
                    "mobile.sheet.account.sign_in_btn".to_string(),
                    Key::MobileShellSignInLabel.t(locale).to_string(),
                    false,
                    44.0,
                ));
            }
            cols.push(rows);
        }
        MobileSheet::ConfirmSignOut => {
            cols.push(vec![
                (
                    "mobile.sheet.sign_out.wait_btn".to_string(),
                    Key::MobileShellSignOutWaitSync.t(locale).to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.sheet.sign_out.save_local_btn".to_string(),
                    Key::MobileShellSignOutSaveLocal.t(locale).to_string(),
                    false,
                    44.0,
                ),
                (
                    "mobile.sheet.sign_out.discard_btn".to_string(),
                    Key::MobileShellSignOutDiscard.t(locale).to_string(),
                    false,
                    44.0,
                ),
            ]);
        }
        MobileSheet::EnableCloud => {
            let mut rows = Vec::new();
            if let Some(ec) = state.cloud.enable_cloud.as_ref() {
                let has_terminal_failure = ec.failure().is_some();
                if !has_terminal_failure
                    && matches!(
                        ec.phase(),
                        affine_client::EnableCloudPhase::PendingConfirmation
                    )
                    && !state.cloud.enable_cloud_candidates.is_empty()
                {
                    for (i, c) in state.cloud.enable_cloud_candidates.iter().enumerate() {
                        rows.push((
                            format!("mobile.sheet.enable_cloud.candidate.{i}"),
                            state.cloud.candidate_display_label(c),
                            state.cloud.enable_cloud_selected_candidate.as_ref() == Some(c),
                            44.0,
                        ));
                    }
                    rows.push((
                        "mobile.sheet.enable_cloud.adopt_btn".to_string(),
                        Key::MobileShellEnableCloudAdoptAction.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                } else if !has_terminal_failure
                    && matches!(
                        ec.phase(),
                        affine_client::EnableCloudPhase::Local
                            | affine_client::EnableCloudPhase::Preparing
                            | affine_client::EnableCloudPhase::PendingConfirmation
                    )
                {
                    let label = if matches!(ec.phase(), affine_client::EnableCloudPhase::Local) {
                        Key::MobileShellEnableCloudStart.t(locale)
                    } else {
                        Key::MobileShellEnableCloudResume.t(locale)
                    };
                    rows.push((
                        "mobile.sheet.enable_cloud.start_btn".to_string(),
                        label.to_string(),
                        false,
                        44.0,
                    ));
                }
                if !matches!(ec.phase(), affine_client::EnableCloudPhase::Cloud) {
                    rows.push((
                        "mobile.sheet.enable_cloud.cancel_btn".to_string(),
                        Key::MobileShellEnableCloudCancel.t(locale).to_string(),
                        false,
                        44.0,
                    ));
                }
            }
            cols.push(rows);
        }
        _ => {}
    }
    disabled
}

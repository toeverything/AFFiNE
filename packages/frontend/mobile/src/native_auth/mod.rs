//! Forward native sign-in actions to the host authentication worker.

mod catalog;

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{AccountAccess, PlatformKind, SignInStep, auth::CaptchaGate};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::Context;

use crate::{MobileSheet, MobileShellView, ShellPreferencesStore, state::SignInField};

pub enum NativeAuthAction {
    OAuth(String),
    Email {
        email: String,
        captcha_required: bool,
    },
    Password(String),
    Code(String),
    Captcha(String),
    RequestCode,
    RequestMagicLink,
    Cancel,
}

pub type NativeAuthDispatch = fn(CanonicalOrigin, NativeAuthAction) -> Option<u64>;

struct AndroidBootstrapCatalog {
    local_ready: bool,
    legacy_probe_pending: bool,
}

#[derive(Default)]
pub(crate) struct NativeAuth {
    dispatch: Option<NativeAuthDispatch>,
    request: Option<(CanonicalOrigin, u64, u64)>,
    pending_probe: Option<(CanonicalOrigin, u64, u64)>,
    next_probe_gen: u64,
    pub(crate) host_has_probe: bool,
    preferences: Option<ShellPreferencesStore>,
    preferred_account: Option<AccountScope>,
    android_bootstrap: Option<AndroidBootstrapCatalog>,
    account_restore: Option<bool>,
    restored_catalog: Option<(AccountScope, Option<u64>)>,
    catalog_changed: Option<Box<dyn Fn()>>,
    feature_catalogs: BTreeMap<AccountScope, Option<u64>>,
    pub(crate) probed_origins: BTreeSet<CanonicalOrigin>,
}

impl MobileShellView {
    pub fn set_native_auth_dispatch(&mut self, dispatch: NativeAuthDispatch) {
        self.native_auth.dispatch = Some(dispatch);
    }

    pub(crate) fn uses_native_auth(&self) -> bool {
        self.native_auth.dispatch.is_some()
    }

    pub(crate) fn cancel_native_auth(&mut self) {
        self.native_auth.pending_probe = None;
        if let Some((origin, _, _)) = self.native_auth.request.take()
            && let Some(dispatch) = self.native_auth.dispatch
        {
            let _ = dispatch(origin, NativeAuthAction::Cancel);
        }
        self.state.cloud.native_sign_in_step = None;
        self.state.cloud.native_sign_in_busy = false;
    }

    pub(crate) fn reconcile_native_auth(&mut self) {
        let stale_session = |session: u64| {
            self.state.active_sheet != MobileSheet::SignIn
                || session != self.state.cloud.sign_in_session_gen
        };
        if self
            .native_auth
            .request
            .as_ref()
            .is_some_and(|(_, _, session)| stale_session(*session))
            || self
                .native_auth
                .pending_probe
                .as_ref()
                .is_some_and(|(_, _, session)| stale_session(*session))
        {
            self.cancel_native_auth();
        }
    }

    pub(crate) fn begin_native_auth_probe(
        &mut self,
        origin: CanonicalOrigin,
    ) -> Option<(u64, u64)> {
        self.reconcile_native_auth();
        if self.state.cloud.native_sign_in_busy || self.state.cloud.cloud_request_in_flight {
            return None;
        }
        self.native_auth.next_probe_gen = self.native_auth.next_probe_gen.wrapping_add(1);
        let probe_gen = self.native_auth.next_probe_gen;
        let session_gen = self.state.cloud.sign_in_session_gen;
        self.state.cloud.sign_in_error = None;
        self.state.cloud.native_sign_in_busy = true;
        self.native_auth.pending_probe = Some((origin, probe_gen, session_gen));
        Some((probe_gen, session_gen))
    }

    pub(crate) fn finish_native_auth_probe(
        &mut self,
        origin: &CanonicalOrigin,
        probe_gen: u64,
        session_gen: u64,
    ) -> bool {
        self.reconcile_native_auth();
        let matches_pending = self.native_auth.pending_probe.as_ref().is_some_and(
            |(pending_origin, pending_gen, pending_session)| {
                pending_origin == origin
                    && *pending_gen == probe_gen
                    && *pending_session == session_gen
            },
        );
        if !matches_pending {
            return false;
        }
        self.native_auth.pending_probe = None;
        let current_origin = self
            .state
            .cloud
            .selected_server_entry()
            .and_then(|entry| CanonicalOrigin::parse(&entry.base_url).ok());
        if self.state.active_sheet != MobileSheet::SignIn
            || self.state.cloud.sign_in_session_gen != session_gen
            || current_origin.as_ref() != Some(origin)
        {
            if self.native_auth.request.is_none() {
                self.state.cloud.native_sign_in_busy = false;
            }
            return false;
        }
        self.state.cloud.native_sign_in_busy = false;
        true
    }

    pub(crate) fn dispatch_native_auth(&mut self, action: NativeAuthAction) -> bool {
        let Some(dispatch) = self.native_auth.dispatch else {
            return false;
        };
        self.reconcile_native_auth();
        if self.state.cloud.native_sign_in_busy || self.state.cloud.cloud_request_in_flight {
            return true;
        }
        let Some(origin) = self
            .state
            .cloud
            .selected_server_entry()
            .and_then(|entry| CanonicalOrigin::parse(&entry.base_url).ok())
        else {
            let locale = self.state.locale();
            self.state.cloud.sign_in_error = Some(
                affine_i18n::Key::CloudSignInSelectServer
                    .t(locale)
                    .to_owned(),
            );
            return true;
        };
        let Some(attempt) = dispatch(origin.clone(), action) else {
            let locale = self.state.locale();
            self.state.cloud.sign_in_error = Some(
                affine_i18n::Key::CloudSignInCloudUnavailableHint
                    .t(locale)
                    .to_owned(),
            );
            return true;
        };
        self.state.cloud.sign_in_error = None;
        self.state.cloud.native_sign_in_busy = true;
        self.native_auth.request = Some((origin, attempt, self.state.cloud.sign_in_session_gen));
        true
    }

    /// Apply a scoped event from the native cloud worker.
    pub fn apply_native_cloud_event(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let Ok(event) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        self.reconcile_native_auth();
        let text = |field| event.get(field).and_then(Value::as_str);
        let attempt = event.get("attempt").and_then(Value::as_u64);
        let current = self
            .native_auth
            .request
            .as_ref()
            .is_some_and(|(origin, id, session)| {
                self.state.active_sheet == MobileSheet::SignIn
                    && Some(*id) == attempt
                    && *session == self.state.cloud.sign_in_session_gen
                    && text("origin").is_none_or(|value| origin.as_str() == value)
            });
        let now = self.clock_ms(cx);
        match text("type") {
            Some("signInStep") if current => {
                let email = self.state.cloud.email_field.text.trim().to_owned();
                let delay = event
                    .get("resendDelayMs")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let resend_at_ms = (now as i64).saturating_add(delay);
                let (step, field) = match text("step") {
                    Some("entering_password") => (
                        SignInStep::EnteringPassword { email },
                        SignInField::Password,
                    ),
                    Some("entering_code") => (
                        SignInStep::EnteringCode {
                            email,
                            attempt_id: String::new(),
                            resend_at_ms,
                        },
                        SignInField::Code,
                    ),
                    Some("waiting_magic_link") => (
                        SignInStep::WaitingMagicLink {
                            email,
                            client_nonce: None,
                            resend_at_ms,
                        },
                        SignInField::Email,
                    ),
                    Some("waiting_oauth") => (
                        SignInStep::WaitingOAuth {
                            provider: text("provider").unwrap_or_default().to_owned(),
                            state: String::new(),
                        },
                        SignInField::Email,
                    ),
                    Some("solving_captcha") => {
                        let gate = match text("captchaGate") {
                            Some("magic_link") => CaptchaGate::MagicLink { client_nonce: None },
                            _ => CaptchaGate::VerificationCode,
                        };
                        (
                            SignInStep::SolvingCaptcha { email, gate },
                            SignInField::Captcha,
                        )
                    }
                    _ => (SignInStep::Idle, SignInField::Email),
                };
                if matches!(step, SignInStep::Idle) {
                    self.native_auth.request = None;
                }
                let waiting_oauth = matches!(step, SignInStep::WaitingOAuth { .. });
                self.state.cloud.native_sign_in_step = Some(step);
                self.state.cloud.native_sign_in_busy = waiting_oauth;
                self.state.cloud.sign_in_focused_field = field;
                if let Some(wait) = self.state.cloud.resend_cooldown_secs(now as i64) {
                    self.schedule_resend_cooldown_refresh(wait, cx);
                }
            }
            Some("error")
                if current
                    && matches!(
                        text("command"),
                        Some("signIn" | "startOAuth" | "openUrl" | "appleCredential")
                    ) =>
            {
                self.state.cloud.native_sign_in_busy = false;
                self.state.cloud.sign_in_error = text("message").map(str::to_owned);
            }
            Some("androidBootstrap") => {
                let Some(local_ready) = event["localCatalogReady"].as_bool() else {
                    return false;
                };
                self.native_auth.android_bootstrap = Some(AndroidBootstrapCatalog {
                    local_ready,
                    legacy_probe_pending: event["legacyProbePending"].as_bool() == Some(true),
                });
                self.notify_native_catalog();
            }
            Some("accountRestore") => {
                self.native_auth.account_restore = match text("state") {
                    Some("pending") => Some(true),
                    Some("ready" | "locked" | "failed") => Some(false),
                    _ => return false,
                };
                self.notify_native_catalog();
            }
            Some("account" | "accessChanged" | "signedIn" | "signOut") => {
                let Some(origin) =
                    text("origin").and_then(|value| CanonicalOrigin::parse(value).ok())
                else {
                    return false;
                };
                let Some(user) = text("userId") else {
                    return false;
                };
                let scope = AccountScope {
                    origin,
                    user_id: user.into(),
                };
                let restored = event["restored"].as_bool() == Some(true);
                match text("access").or_else(|| text("state")) {
                    Some("active") => {
                        let signed_in = current && text("type") == Some("signedIn");
                        if !signed_in && !self.register_restored_server(&scope.origin) {
                            return false;
                        }
                        let known = self.state.cloud.accounts.get(&scope);
                        let email =
                            if signed_in && !self.state.cloud.email_field.text.trim().is_empty() {
                                self.state.cloud.email_field.text.trim().to_owned()
                            } else {
                                known.map_or_else(String::new, |account| account.email.clone())
                            };
                        let load_catalog =
                            known.is_none_or(|account| account.access != AccountAccess::Active);
                        if signed_in {
                            self.native_auth.request = None;
                            self.state.cloud.native_sign_in_step = None;
                            self.state.cloud.native_sign_in_busy = false;
                            self.state.restore_native_signed_in_access(&scope);
                            self.play_haptic(4);
                        }
                        if load_catalog || signed_in {
                            self.state.apply_signed_in_account(
                                scope.clone(),
                                &email,
                                "Cloud",
                                None,
                                now,
                                signed_in,
                            );
                        }
                        let is_active =
                            self.state.cloud.effective_access(&scope) == AccountAccess::Active;
                        if is_active {
                            if signed_in {
                                self.persist_native_account();
                            } else if self.state.cloud.active_account.is_none()
                                || restored
                                    && self.native_auth.preferred_account.as_ref() == Some(&scope)
                            {
                                self.state.cloud.active_account = Some(scope.clone());
                            }
                        }
                        self.state.sync_account_settings();
                        if is_active {
                            if load_catalog || signed_in {
                                self.refresh_native_catalog(scope, restored, cx);
                            } else if self.server_features_used() {
                                self.ensure_account_server_features(scope, cx);
                            }
                        }
                    }
                    Some(access @ ("vault_locked" | "reauth_required")) => {
                        if restored
                            && self.state.cloud.registry.platform() == PlatformKind::Android
                            && !self.register_restored_server(&scope.origin)
                        {
                            return false;
                        }
                        if !self.state.cloud.accounts.contains_key(&scope) {
                            self.state.apply_signed_in_account(
                                scope.clone(),
                                "",
                                "Cloud",
                                None,
                                now,
                                false,
                            );
                        }
                        if access == "vault_locked" {
                            self.state.mark_vault_locked(&scope);
                        } else {
                            self.state.mark_account_reauth_required(&scope);
                        }
                    }
                    Some("signed_out" | "signedOut") => {
                        self.state
                            .remove_account_and_cloud_workspaces(&scope, false, now);
                        self.persist_native_account();
                    }
                    Some("sealed") => self.state.revoke_access(&scope, text("workspaceId"), now),
                    _ => return false,
                }
                if !restored {
                    self.notify_native_catalog();
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests;

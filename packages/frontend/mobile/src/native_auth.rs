//! Forward native sign-in actions to the host authentication worker.

use affine_client::{AccountAccess, SignInStep, auth::CaptchaGate};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::Context;

use crate::{MobileSheet, MobileShellView, state::SignInField};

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

#[derive(Default)]
pub(crate) struct NativeAuth {
    dispatch: Option<NativeAuthDispatch>,
    request: Option<(CanonicalOrigin, u64, u64)>,
}

impl MobileShellView {
    pub fn set_native_auth_dispatch(&mut self, dispatch: NativeAuthDispatch) {
        self.native_auth.dispatch = Some(dispatch);
    }

    pub(crate) fn uses_native_auth(&self) -> bool {
        self.native_auth.dispatch.is_some()
    }

    pub(crate) fn cancel_native_auth(&mut self) {
        if let Some((origin, _, _)) = self.native_auth.request.take()
            && let Some(dispatch) = self.native_auth.dispatch
        {
            let _ = dispatch(origin, NativeAuthAction::Cancel);
        }
        self.state.cloud.native_sign_in_step = None;
        self.state.cloud.native_sign_in_busy = false;
    }

    pub(crate) fn reconcile_native_auth(&mut self) {
        if self
            .native_auth
            .request
            .as_ref()
            .is_some_and(|(_, _, session)| {
                self.state.active_sheet != MobileSheet::SignIn
                    || *session != self.state.cloud.sign_in_session_gen
            })
        {
            self.cancel_native_auth();
        }
    }

    pub(crate) fn dispatch_native_auth(&mut self, action: NativeAuthAction) -> bool {
        let Some(dispatch) = self.native_auth.dispatch else {
            return false;
        };
        self.reconcile_native_auth();
        if self.state.cloud.native_sign_in_busy {
            return true;
        }
        let Some(origin) = self
            .state
            .cloud
            .selected_server_entry()
            .and_then(|entry| CanonicalOrigin::parse(&entry.base_url).ok())
        else {
            self.state.cloud.sign_in_error = Some("Select a server.".into());
            return true;
        };
        let Some(attempt) = dispatch(origin.clone(), action) else {
            self.state.cloud.sign_in_error = Some("Sign-in service is unavailable.".into());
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
                    Some("solving_captcha") => (
                        SignInStep::SolvingCaptcha {
                            email,
                            gate: CaptchaGate::VerificationCode,
                        },
                        SignInField::Captcha,
                    ),
                    _ => (SignInStep::Idle, SignInField::Email),
                };
                self.state.cloud.native_sign_in_step = Some(step);
                self.state.cloud.native_sign_in_busy = false;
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
                match text("access").or_else(|| text("state")) {
                    Some("active") => {
                        let signed_in = current && text("type") == Some("signedIn");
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
                            self.play_haptic(4);
                        }
                        self.state.apply_signed_in_account(
                            scope.clone(),
                            &email,
                            "Cloud",
                            None,
                            now,
                            signed_in,
                        );
                        if let Some(account) = self.state.cloud.accounts.get_mut(&scope) {
                            account.access = AccountAccess::Active;
                        }
                        self.state.sync_account_settings();
                        if load_catalog || signed_in {
                            self.refresh_native_catalog(scope, cx);
                        }
                    }
                    Some("vault_locked") => {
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
                        self.state.mark_vault_locked(&scope);
                    }
                    Some("reauth_required") => self.state.mark_account_reauth_required(&scope),
                    Some("signed_out" | "signedOut") => self
                        .state
                        .remove_account_and_cloud_workspaces(&scope, false, now),
                    Some("sealed") => self.state.revoke_access(&scope, text("workspaceId"), now),
                    _ => return false,
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn refresh_native_catalog(&self, scope: AccountScope, cx: &mut Context<Self>) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        cx.spawn(async move |view, cx| {
            let Some(mut checkout) = crate::cloud_actions::HostCheckout::take(&shared) else {
                return;
            };
            let Some(port) = checkout.as_mut().and_then(|host| host.catalog_port()) else {
                return;
            };
            let Ok(workspaces) = port.list_workspaces(&scope).await else {
                return;
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                if shell.state.cloud.effective_access(&scope) == AccountAccess::Active {
                    for workspace in workspaces {
                        shell.state.add_joined_workspace(
                            &scope,
                            &workspace.id,
                            Some(workspace.name),
                        );
                        if let Some(stored) =
                            shell.state.workspace_store.iter_mut().find(|stored| {
                                stored.scope.workspace_id == workspace.id
                                    && crate::state::workspace_account_scope(stored).as_ref()
                                        == Some(&scope)
                            })
                        {
                            stored.catalog_read_only = workspace.read_only;
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MobileLocale, seed_showcase_state};
    use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    #[test]
    fn background_account_events_keep_selection_until_the_current_attempt_signs_in() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let a = AccountScope {
            origin: origin.clone(),
            user_id: "alice".into(),
        };
        let b = AccountScope {
            origin: origin.clone(),
            user_id: "bob".into(),
        };
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        Application::with_platform(platform).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        MobileShellView::new(
                            seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-01"),
                            cx,
                        )
                    })
                })
                .unwrap();
            window
                .update(cx, |shell, _, cx| {
                    shell.state.register_signed_in_account(
                        a.clone(),
                        "alice@example.com",
                        "Cloud",
                        0.0,
                    );
                    shell.state.register_signed_in_account(
                        b.clone(),
                        "bob@example.com",
                        "Cloud",
                        0.0,
                    );
                    shell.state.add_joined_workspace(
                        &b,
                        "bob-workspace",
                        Some("Bob's workspace".into()),
                    );
                    let bob_workspace = shell
                        .state
                        .workspace_store
                        .iter()
                        .position(|ws| ws.summary.id == "bob-workspace")
                        .unwrap();
                    shell.state.select_workspace(bob_workspace, 0.0);
                    shell.state.open_sign_in_sheet(
                        None,
                        Some(MobileSheet::WorkspaceSelector),
                        None,
                        0.0,
                    );
                    shell
                        .state
                        .cloud
                        .email_field
                        .set("alice@example.com".to_owned());
                    shell.native_auth.request =
                        Some((origin.clone(), 20, shell.state.cloud.sign_in_session_gen));

                    let event = |kind: &str, attempt: u64| {
                        serde_json::json!({
                            "type": kind, "attempt": attempt,
                            "origin": origin.as_str(), "userId": a.user_id, "access": "active"
                        })
                        .to_string()
                    };

                    for kind in ["account", "accessChanged", "signedIn"] {
                        shell.state.mark_vault_locked(&a);
                        assert!(shell.apply_native_cloud_event(&event(kind, 19), cx));
                        assert_eq!(shell.state.cloud.accounts[&a].access, AccountAccess::Active);
                        assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&b));
                        assert_eq!(shell.state.active_workspace().summary.id, "bob-workspace");
                        assert_eq!(shell.state.active_sheet, MobileSheet::SignIn);
                    }

                    assert!(shell.apply_native_cloud_event(&event("signedIn", 20), cx));
                    assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&a));
                    assert_eq!(shell.state.active_sheet, MobileSheet::WorkspaceSelector);
                    assert!(shell.native_auth.request.is_none());
                })
                .unwrap();
        });
    }
}

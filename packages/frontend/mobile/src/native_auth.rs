//! Forward native sign-in actions to the host authentication worker.

use std::time::Duration;

use affine_client::{
    AccountAccess, SignInStep,
    auth::CaptchaGate,
    remote::{RemoteError, RemoteWorkspace},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::Context;

use crate::{
    MobileSheet, MobileShellView,
    cloud_actions::HostCheckout,
    collab_actions::{HostTurn, wait_for_host},
    state::SignInField,
};

/// The wait before the second read of a workspace list after a transient failure. Each
/// further read waits twice as long, up to `CATALOG_LONGEST_WAIT`.
const CATALOG_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between two reads, also for a longer `Retry-After` of the server.
const CATALOG_LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How many times a sign-in reads the workspace list before it waits for the next sign-in or
/// launch.
const CATALOG_READS: u32 = 5;
/// How many host waits (3 s each) a sign-in spends on the host that other requests hold,
/// apart from the reads.
const CATALOG_HOST_WAITS: u32 = 10;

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
    pending_probe: Option<(CanonicalOrigin, u64, u64)>,
    next_probe_gen: u64,
    pub(crate) host_has_probe: bool,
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

    /// Read the workspace list of `scope` and add its workspaces beside the ones the shell lists.
    /// A sign-in starts other reads (the inbox, a second account event), so the read waits for
    /// the host that one of them holds, and reads again after a transient failure, while the
    /// same sign-in of the account stays active. A late answer of an earlier sign-in changes
    /// nothing.
    fn refresh_native_catalog(&self, scope: AccountScope, cx: &mut Context<Self>) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let epoch = self.state.cloud.session_epoch_for(&scope);
        let mut first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let current = |shell: &mut MobileShellView| shell.catalog_reader_current(&scope, epoch);
            let (mut host_waits, mut reads, mut backoff) = (0, 0, CATALOG_RETRY);
            loop {
                if !view.update(cx, |shell, _| current(shell)).unwrap_or(false) {
                    return;
                }
                let mut checkout =
                    match wait_for_host(first.take(), &shared, &view, cx, current).await {
                        HostTurn::Ready(checkout) => checkout,
                        HostTurn::Stale => return,
                        HostTurn::Busy => {
                            host_waits += 1;
                            if host_waits == CATALOG_HOST_WAITS {
                                return;
                            }
                            first = HostCheckout::take(&shared);
                            continue;
                        }
                    };
                let Some(port) = checkout.as_mut().and_then(|host| host.catalog_port()) else {
                    return;
                };
                let listed = port.list_workspaces(&scope).await;
                drop(checkout);
                reads += 1;
                let wait = match listed {
                    Ok(workspaces) => {
                        let _ = view.update(cx, |shell, cx| {
                            if shell.catalog_reader_current(&scope, epoch) {
                                shell.add_catalog_workspaces(&scope, workspaces, cx);
                            }
                        });
                        return;
                    }
                    Err(RemoteError::TransientNetwork) => backoff,
                    Err(RemoteError::RateLimited { retry_after_ms }) => retry_after_ms
                        .map_or(backoff, |ms| {
                            Duration::from_millis(ms).min(CATALOG_LONGEST_WAIT)
                        }),
                    // The authentication worker reports an expired, revoked, or deleted
                    // account; another failure does not pass with a retry.
                    Err(_) => return,
                };
                if reads == CATALOG_READS {
                    return;
                }
                cx.background_executor().timer(wait).await;
                backoff = (backoff * 2).min(CATALOG_LONGEST_WAIT);
                first = HostCheckout::take(&shared);
            }
        })
        .detach();
    }

    /// Whether a workspace list read for the sign-in `epoch` of `scope` still applies.
    fn catalog_reader_current(&self, scope: &AccountScope, epoch: Option<u64>) -> bool {
        self.state.cloud.effective_access(scope) == AccountAccess::Active
            && self.state.cloud.session_epoch_for(scope) == epoch
    }

    fn add_catalog_workspaces(
        &mut self,
        scope: &AccountScope,
        workspaces: Vec<RemoteWorkspace>,
        cx: &mut Context<Self>,
    ) {
        for workspace in workspaces {
            self.state
                .add_joined_workspace(scope, &workspace.id, Some(workspace.name));
            if let Some(stored) = self.state.workspace_store.iter_mut().find(|stored| {
                stored.scope.workspace_id == workspace.id
                    && crate::state::workspace_account_scope(stored).as_ref() == Some(scope)
            }) {
                stored.catalog_read_only = workspace.read_only;
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Locale, seed_showcase_state};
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
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01"),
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

    /// A workspace list that fails with the queued errors first.
    #[derive(Clone, Default)]
    struct Catalog {
        failures: std::sync::Arc<std::sync::Mutex<Vec<RemoteError>>>,
        reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl affine_client::remote::CatalogPort for Catalog {
        fn list_workspaces<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> affine_client::remote::RemoteFuture<'a, Vec<RemoteWorkspace>> {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let failure = self.failures.lock().unwrap().pop();
            Box::pin(std::future::ready(match failure {
                Some(error) => Err(error),
                None => Ok(vec![RemoteWorkspace {
                    id: "ws-cloud".into(),
                    name: "Cloud Space".into(),
                    read_only: false,
                }]),
            }))
        }

        fn create_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Option<Vec<u8>>,
        ) -> affine_client::remote::RemoteFuture<'a, RemoteWorkspace> {
            Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
        }

        fn delete_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> affine_client::remote::RemoteFuture<'a, ()> {
            Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
        }

        fn account_profile<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountProfile>
        {
            Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
        }

        fn quota<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::Quota> {
            Box::pin(std::future::ready(Err(RemoteError::TransientNetwork)))
        }
    }

    impl crate::state::MobileCloudHost for Catalog {
        fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
            Some(self)
        }
    }

    #[test]
    fn sign_in_lists_cloud_workspaces_after_held_hosts_failures_and_a_new_sign_in() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").unwrap();
        let alice = AccountScope {
            origin: origin.clone(),
            user_id: "alice".into(),
        };
        let half_second = std::time::Duration::from_millis(500);
        let rate_limited = |retry_after_ms| RemoteError::RateLimited { retry_after_ms };
        // (case, host held until the first half second, sign out and in again while it is held,
        // failures of the reads (the last one first), half seconds until the list shows, reads)
        let cases: [(&str, bool, bool, Vec<RemoteError>, Option<u32>, usize); 7] = [
            ("free host", false, false, vec![], Some(0), 1),
            ("held host", true, false, vec![], Some(1), 1),
            ("new sign-in", true, true, vec![], Some(1), 1),
            (
                "offline",
                false,
                false,
                vec![RemoteError::TransientNetwork],
                Some(2),
                2,
            ),
            (
                "offline twice",
                false,
                false,
                vec![RemoteError::TransientNetwork, rate_limited(None)],
                Some(6),
                3,
            ),
            (
                "retry after",
                false,
                false,
                vec![rate_limited(Some(4_000))],
                Some(8),
                2,
            ),
            (
                "revoked",
                false,
                false,
                vec![RemoteError::PermissionRevoked],
                None,
                1,
            ),
        ];
        for (case, held, sign_in_again, failures, listed_at, reads) in cases {
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let catalog = Catalog::default();
            *catalog.failures.lock().unwrap() = failures;
            let read_count = catalog.reads.clone();
            let window = std::rc::Rc::new(std::cell::Cell::new(None));
            let out = window.clone();
            let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
                crate::register_mobile_fonts(cx).unwrap();
                let handle = cx
                    .open_window(WindowOptions::default(), |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(
                                seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11"),
                                cx,
                            );
                            view.set_cloud_host(Box::new(catalog));
                            view
                        })
                    })
                    .unwrap();
                out.set(Some(handle));
            });
            let view = window.take().unwrap();
            let listed = || {
                app.update(|cx| {
                    view.update(cx, |shell, _, _| {
                        shell
                            .state
                            .workspace_store
                            .iter()
                            .any(|ws| ws.summary.id == "ws-cloud")
                    })
                })
                .unwrap()
            };
            let mut held_host = app
                .update(|cx| {
                    view.update(cx, |shell, _, cx| {
                        let held = held
                            .then(|| shell.cloud_host.as_ref().and_then(HostCheckout::take))
                            .flatten();
                        let event = |access: &str| {
                            serde_json::json!({
                                "type": "account", "origin": origin.as_str(),
                                "userId": alice.user_id, "access": access
                            })
                            .to_string()
                        };
                        assert!(shell.apply_native_cloud_event(&event("active"), cx));
                        if sign_in_again {
                            assert!(shell.apply_native_cloud_event(&event("signed_out"), cx));
                            assert!(shell.apply_native_cloud_event(&event("active"), cx));
                        }
                        held
                    })
                })
                .unwrap();
            platform.run_until_parked();
            let mut first_listed = listed().then_some(0);
            for step in 1..=20 {
                drop(held_host.take());
                platform.advance_clock(half_second);
                platform.run_until_parked();
                if first_listed.is_none() && listed() {
                    first_listed = Some(step);
                }
            }
            assert_eq!(first_listed, listed_at, "{case}: half seconds until listed");
            assert_eq!(
                read_count.load(std::sync::atomic::Ordering::Relaxed),
                reads,
                "{case}: reads"
            );
        }
    }

    #[test]
    fn finish_probe_clears_busy_when_origin_changes_without_request() {
        let origin_a = CanonicalOrigin::parse("https://a.example.com").unwrap();
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-07");
        state
            .cloud
            .registry
            .add_self_hosted_server("self-a", "https://a.example.com", None)
            .unwrap();
        state
            .cloud
            .registry
            .add_self_hosted_server("self-b", "https://b.example.com", None)
            .unwrap();
        state.cloud.select_server("self-a");
        state.open_sign_in_sheet(None, None, None, 0.0);

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        Application::with_platform(platform).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap();
            window
                .update(cx, |shell, _, _| {
                    let (probe_gen, session_gen) = shell
                        .begin_native_auth_probe(origin_a.clone())
                        .expect("begin probe");
                    assert!(shell.state.cloud.native_sign_in_busy);
                    shell.state.cloud.select_server("self-b");
                    shell.state.cloud.sign_in_session_gen = session_gen;
                    assert!(!shell.finish_native_auth_probe(&origin_a, probe_gen, session_gen));
                    assert!(shell.native_auth.pending_probe.is_none());
                    assert!(!shell.state.cloud.native_sign_in_busy);
                })
                .unwrap();
        });
    }
}

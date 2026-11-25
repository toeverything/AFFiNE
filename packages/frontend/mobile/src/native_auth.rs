//! Forward native sign-in actions to the host authentication worker.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use affine_client::{
    AccountAccess, PlatformKind, SignInStep,
    auth::CaptchaGate,
    remote::{RemoteError, RemoteWorkspace},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::Value;
use ui::{AsyncApp, Context, WeakEntity};

use crate::{
    MobileSheet, MobileShellView, ShellPreferencesStore,
    cloud_actions::{HostCheckout, probe_server_config},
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
    /// Notify the host when bootstrap, account restore, or the active workspace list changes.
    pub fn on_native_catalog_changed(&mut self, callback: impl Fn() + 'static) {
        self.native_auth.catalog_changed = Some(Box::new(callback));
    }

    /// Whether the first account restore has reported an outcome.
    pub fn native_account_restore_settled(&self) -> bool {
        self.native_auth.account_restore == Some(false)
    }

    /// The Android bootstrap has reported whether its local workspace list is ready.
    pub fn native_local_catalog_ready(&self) -> Option<bool> {
        self.native_auth
            .android_bootstrap
            .as_ref()
            .map(|catalog| catalog.local_ready)
    }

    /// Whether the Android legacy probe can still identify an unknown server of a workspace link.
    pub fn native_legacy_probe_pending(&self, origin: Option<&CanonicalOrigin>) -> bool {
        let Some(origin) = origin else { return false };
        let probing = self.native_auth.android_bootstrap.as_ref().map_or_else(
            || self.native_accounts_restoring(),
            |catalog| catalog.legacy_probe_pending,
        );
        probing && !self.native_server_is_known(origin.as_str())
    }

    /// Stop waiting for a retry after Android mounts a cloud workspace.
    pub fn finish_native_legacy_probe(&mut self) -> bool {
        self.native_auth
            .android_bootstrap
            .as_mut()
            .is_some_and(|catalog| std::mem::take(&mut catalog.legacy_probe_pending))
    }

    /// Whether the vault is still reporting the accounts of the first restore.
    pub fn native_accounts_restoring(&self) -> bool {
        self.native_auth.account_restore == Some(true)
    }

    /// Whether the cold-start workspace list for the link's server can still arrive.
    pub fn native_catalog_pending(&self, origin: Option<&CanonicalOrigin>) -> bool {
        let cloud = &self.state.cloud;
        let origin = origin.map_or_else(|| cloud.official_cloud_url(), CanonicalOrigin::as_str);
        let active = cloud.active_account.as_ref();
        if self.native_accounts_restoring() {
            let active =
                active.filter(|scope| cloud.effective_access(scope) == AccountAccess::Active);
            let preferred = self.native_auth.preferred_account.as_ref();
            return active.is_some_and(|scope| scope.origin.as_str() == origin)
                || preferred.is_some_and(|scope| scope.origin.as_str() == origin)
                || (active.is_none() && self.native_server_is_known(origin));
        }
        self.native_auth
            .restored_catalog
            .as_ref()
            .is_some_and(|(scope, epoch)| {
                scope.origin.as_str() == origin
                    && active == Some(scope)
                    && self.catalog_reader_current(scope, *epoch)
            })
    }

    fn native_server_is_known(&self, origin: &str) -> bool {
        self.state.cloud.registry.list().iter().any(|server| {
            CanonicalOrigin::parse(&server.base_url).is_ok_and(|known| known.as_str() == origin)
        })
    }

    fn notify_native_catalog(&self) {
        if let Some(callback) = &self.native_auth.catalog_changed {
            callback();
        }
    }

    /// Load the server IDs of the Android shell before the vault publishes its accounts.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn restore_android_cloud_preferences(&mut self, path: std::path::PathBuf) {
        use affine_client::ServerEntry;

        let prefs = ShellPreferencesStore::in_memory();
        prefs.bind_path(path);
        if let Some(entries) = prefs
            .get_extension_pref("cloud", "servers")
            .and_then(|json| serde_json::from_str::<Vec<ServerEntry>>(&json).ok())
        {
            self.state.cloud.registry.preserve_entries_from(&entries);
        }
        self.native_auth.preferred_account = prefs
            .get_extension_pref("cloud", "account")
            .and_then(|json| serde_json::from_str::<(String, String)>(&json).ok())
            .and_then(|(origin, user_id)| {
                Some(AccountScope {
                    origin: CanonicalOrigin::parse(&origin).ok()?,
                    user_id,
                })
            });
        self.native_auth.preferences = Some(prefs);
    }

    /// Save server metadata when the host has a native preferences file.
    pub fn persist_native_servers(&self) {
        if let Some(prefs) = &self.native_auth.preferences
            && let Ok(entries) = serde_json::to_string(self.state.cloud.registry.list())
        {
            prefs.set_extension_pref("cloud", "servers", &entries);
        }
    }

    fn persist_native_account(&mut self) {
        if let Some(prefs) = &self.native_auth.preferences {
            self.native_auth.preferred_account = self.state.cloud.active_account.clone();
            if let Some(scope) = &self.native_auth.preferred_account {
                if let Ok(account) = serde_json::to_string(&(scope.origin.as_str(), &scope.user_id))
                {
                    prefs.set_extension_pref("cloud", "account", &account);
                }
            } else {
                prefs.remove_extension_pref("cloud", "account");
            }
        }
    }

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
                        if let Some(account) = self.state.cloud.accounts.get_mut(&scope) {
                            account.access = AccountAccess::Active;
                        }
                        if signed_in {
                            self.persist_native_account();
                        } else if self.state.cloud.active_account.is_none()
                            || restored
                                && self.native_auth.preferred_account.as_ref() == Some(&scope)
                        {
                            self.state.cloud.active_account = Some(scope.clone());
                        }
                        self.state.sync_account_settings();
                        if load_catalog || signed_in {
                            self.refresh_native_catalog(scope, restored, cx);
                        } else if self.server_features_used() {
                            self.ensure_account_server_features(scope, cx);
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

    fn register_restored_server(&mut self, origin: &CanonicalOrigin) -> bool {
        let registry = &mut self.state.cloud.registry;
        if !registry.can_add_self_hosted() || registry.get_by_origin(origin).is_some() {
            return true;
        }
        // Old vaults store the origin. The hash gives the server a stable ID.
        let id = format!(
            "srv-{}",
            affine_store::blob::compute_sha256_hex(origin.as_str().as_bytes())
        );
        if registry
            .add_self_hosted_server(id, origin.as_str(), None)
            .is_err()
        {
            return false;
        }
        self.persist_native_servers();
        true
    }

    /// Read the workspace list of `scope` and add its workspaces beside the ones the shell lists.
    /// A sign-in starts other reads (the inbox, a second account event), so the read waits for
    /// the host that one of them holds, and reads again after a transient failure, while the
    /// same sign-in of the account stays active. A late answer of an earlier sign-in changes
    /// nothing.
    fn refresh_native_catalog(
        &mut self,
        scope: AccountScope,
        restored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let epoch = self.state.cloud.session_epoch_for(&scope);
        let read_profile = self.state.cloud.registry.platform() == PlatformKind::Android;
        if read_profile
            && restored
            && self.state.cloud.active_account.as_ref() == Some(&scope)
            && self.catalog_reader_current(&scope, epoch)
        {
            self.native_auth.restored_catalog = Some((scope.clone(), epoch));
        }
        let mut first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let current = |shell: &mut MobileShellView| shell.catalog_reader_current(&scope, epoch);
            let (mut host_waits, mut reads, mut backoff) = (0, 0, CATALOG_RETRY);
            loop {
                if !view.update(cx, |shell, _| current(shell)).unwrap_or(false) {
                    break;
                }
                let mut checkout =
                    match wait_for_host(first.take(), &shared, &view, cx, current).await {
                        HostTurn::Ready(checkout) => checkout,
                        HostTurn::Stale => break,
                        HostTurn::Busy => {
                            host_waits += 1;
                            if host_waits == CATALOG_HOST_WAITS {
                                break;
                            }
                            first = HostCheckout::take(&shared);
                            continue;
                        }
                    };
                let Some(port) = checkout.as_mut().and_then(|host| host.catalog_port()) else {
                    break;
                };
                let wait = match port.list_workspaces(&scope).await {
                    Ok(workspaces) => {
                        let _ = view.update(cx, |shell, cx| {
                            if shell.catalog_reader_current(&scope, epoch) {
                                shell.add_catalog_workspaces(&scope, workspaces, cx);
                                shell.finish_restored_catalog(&scope, epoch, cx);
                            }
                        });
                        None
                    }
                    Err(RemoteError::TransientNetwork) => Some(backoff),
                    Err(RemoteError::RateLimited { retry_after_ms }) => {
                        Some(retry_after_ms.map_or(backoff, |ms| {
                            Duration::from_millis(ms).min(CATALOG_LONGEST_WAIT)
                        }))
                    }
                    // The authentication worker reports an expired, revoked, or deleted
                    // account; another failure does not pass with a retry.
                    Err(_) => break,
                };
                if read_profile
                    && wait.is_none()
                    && view.update(cx, |shell, _| current(shell)).unwrap_or(false)
                    && let Ok(profile) = port.account_profile(&scope).await
                    && profile.id == scope.user_id
                {
                    let _ = view.update(cx, |shell, cx| {
                        if current(shell)
                            && let Some(account) = shell.state.cloud.accounts.get_mut(&scope)
                        {
                            if let Some(email) = profile.email.filter(|email| !email.is_empty()) {
                                account.email = email;
                            }
                            if let Some(name) = profile.name.filter(|name| !name.is_empty()) {
                                account.display_name = name;
                            } else if let Some((name, _)) = account.email.split_once('@') {
                                account.display_name = name.to_owned();
                            }
                            shell.state.sync_account_settings();
                            cx.notify();
                        }
                    });
                }
                if wait.is_none() {
                    let ready = view
                        .update(cx, |shell, _| {
                            if current(shell) {
                                shell
                                    .native_auth
                                    .feature_catalogs
                                    .insert(scope.clone(), epoch);
                                shell.server_features_used()
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if ready {
                        Self::read_account_server_features(&mut checkout, &scope, epoch, &view, cx)
                            .await;
                    }
                }
                drop(checkout);
                reads += 1;
                let Some(wait) = wait else { break };
                if reads == CATALOG_READS {
                    break;
                }
                cx.background_executor().timer(wait).await;
                backoff = (backoff * 2).min(CATALOG_LONGEST_WAIT);
                first = HostCheckout::take(&shared);
            }
            let _ = view.update(cx, |shell, cx| {
                shell.finish_restored_catalog(&scope, epoch, cx)
            });
        })
        .detach();
    }

    pub(crate) fn ensure_account_server_features(
        &mut self,
        scope: AccountScope,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.state.cloud.session_epoch_for(&scope);
        if self.native_auth.feature_catalogs.get(&scope) != Some(&epoch)
            || !self.needs_account_server_features(&scope, epoch)
        {
            return;
        }
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let first = HostCheckout::take(&shared);
        cx.spawn(async move |view, cx| {
            let current = |shell: &mut Self| shell.needs_account_server_features(&scope, epoch);
            if let HostTurn::Ready(mut checkout) =
                wait_for_host(first, &shared, &view, cx, current).await
            {
                Self::read_account_server_features(&mut checkout, &scope, epoch, &view, cx).await;
            }
        })
        .detach();
    }

    fn needs_account_server_features(&self, scope: &AccountScope, epoch: Option<u64>) -> bool {
        self.native_auth.host_has_probe
            && self.catalog_reader_current(scope, epoch)
            && !self.native_auth.probed_origins.contains(&scope.origin)
    }

    async fn read_account_server_features(
        checkout: &mut HostCheckout,
        scope: &AccountScope,
        epoch: Option<u64>,
        view: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) {
        let Ok(Some(id)) = view.update(cx, |shell, _| {
            if !shell.needs_account_server_features(scope, epoch) {
                return None;
            }
            shell
                .state
                .cloud
                .registry
                .get_by_origin(&scope.origin)
                .map(|entry| entry.id.clone())
        }) else {
            return;
        };
        let Some(host) = checkout.as_mut() else {
            return;
        };
        let result = probe_server_config(host, &scope.origin).await;
        let _ = view.update(cx, |shell, cx| {
            if !shell.catalog_reader_current(scope, epoch) || matches!(result, Ok(None)) {
                return;
            }
            if let Ok(Some(probe)) = result {
                shell
                    .native_auth
                    .probed_origins
                    .insert(scope.origin.clone());
                if shell.store_server_features(&id, &scope.origin, &probe) {
                    cx.notify();
                }
            } else {
                shell.apply_server_probe(&id, &scope.origin, &result, true);
                cx.notify();
            }
        });
    }

    fn finish_restored_catalog(
        &mut self,
        scope: &AccountScope,
        epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self
            .native_auth
            .restored_catalog
            .as_ref()
            .map(|(scope, epoch)| (scope, *epoch))
            == Some((scope, epoch))
        {
            self.native_auth.restored_catalog = None;
            self.notify_native_catalog();
            cx.notify();
        }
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
    fn server_features_probe_and_persist_for_active_restored_accounts() {
        assert_startup_probe(PlatformKind::Android, Some(true), true);
    }

    #[test]
    fn server_features_probe_ios_self_hosted_account_without_restore_flag() {
        assert_startup_probe(PlatformKind::Ios, None, false);
    }

    fn assert_startup_probe(
        platform_kind: PlatformKind,
        restored: Option<bool>,
        use_at_start: bool,
    ) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use affine_client::remote::{RemoteFuture, ServerProbe, ServerProbePort};

        struct Probe {
            calls: Arc<AtomicUsize>,
            catalog: Catalog,
            platform: PlatformKind,
        }
        impl crate::state::MobileCloudHost for Probe {
            fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
                Some(self)
            }

            fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
                Some(&mut self.catalog)
            }
        }
        impl ServerProbePort for Probe {
            fn probe<'a>(
                &'a mut self,
                origin: &'a CanonicalOrigin,
            ) -> RemoteFuture<'a, ServerProbe> {
                assert_eq!(origin.as_str(), "https://notes.example.com");
                let previous = self.calls.fetch_add(1, Ordering::Relaxed);
                assert_eq!(self.catalog.reads.load(Ordering::Relaxed), previous + 1);
                assert_eq!(
                    self.catalog.profile_reads.load(Ordering::Relaxed),
                    if self.platform == PlatformKind::Android {
                        previous + 1
                    } else {
                        0
                    }
                );
                if self.platform == PlatformKind::Android && previous == 0 {
                    return Box::pin(async { Err(RemoteError::TransientNetwork) });
                }
                Box::pin(async {
                    Ok(ServerProbe {
                        name: "Notes".into(),
                        version: "0.28.0".into(),
                        captcha_required: false,
                        capabilities: None,
                        oauth_providers: None,
                        config: Some(serde_json::json!({"features": ["Sync"]})),
                    })
                })
            }
        }
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let catalog = Catalog::default();
        let prefs = ShellPreferencesStore::in_memory();
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
                        state.cloud.set_platform(platform_kind);
                        let mut shell = MobileShellView::new(state, cx);
                        shell.native_auth.preferences = Some(prefs.clone());
                        shell.set_cloud_host(Box::new(Probe {
                            calls: calls.clone(),
                            catalog: catalog.clone(),
                            platform: platform_kind,
                        }));
                        if use_at_start {
                            shell.configure(|slots| {
                                slots.server_features();
                            });
                        }
                        shell
                    })
                })
            })
            .unwrap();
        platform.run_until_parked();
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://notes.example.com").unwrap(),
            user_id: "lin".into(),
        };
        if use_at_start {
            app.update(|cx| {
                win.update(cx, |shell, _, _| {
                    shell
                        .state
                        .cloud
                        .registry
                        .add_self_hosted_server(
                            "notes",
                            scope.origin.as_str(),
                            Some(serde_json::json!({"version": "0.28.0", "features": ["Indexer"]})),
                        )
                        .unwrap();
                })
                .unwrap();
            });
        }
        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                let mut event = serde_json::json!({
                    "type": "account", "origin": scope.origin.as_str(), "userId": scope.user_id,
                    "access": "active",
                });
                if let Some(restored) = restored {
                    event["restored"] = restored.into();
                }
                assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                assert_eq!(shell.state.cloud.active_account.as_ref(), Some(&scope));
                let entry = shell
                    .state
                    .cloud
                    .registry
                    .get_by_origin(&scope.origin)
                    .unwrap();
                assert!(entry.is_self_hosted);
                assert_eq!(shell.state.cloud.accounts[&scope].server_id, entry.id);
            })
        })
        .unwrap();
        platform.run_until_parked();
        if use_at_start {
            assert_eq!(calls.load(Ordering::Relaxed), 1);
            app.update(|cx| {
                win.update(cx, |shell, _, cx| {
                    let entry = shell
                        .state
                        .cloud
                        .registry
                        .get_by_origin(&scope.origin)
                        .unwrap();
                    assert_eq!(
                        entry.feature_names().unwrap().collect::<Vec<_>>(),
                        ["Indexer"]
                    );
                    shell.refresh_native_catalog(scope.clone(), restored.unwrap_or(false), cx);
                })
                .unwrap();
            });
            platform.run_until_parked();
        } else {
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            app.update(|cx| {
                win.update(cx, |shell, _, _| {
                    shell.configure(|slots| {
                        slots.server_features();
                    });
                })
                .unwrap();
            });
            platform.run_until_parked();
        }
        let expected = if use_at_start { 2 } else { 1 };
        assert_eq!(calls.load(Ordering::Relaxed), expected);
        assert_eq!(catalog.reads.load(Ordering::Relaxed), expected);
        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                let event = serde_json::json!({
                    "type": "account", "origin": scope.origin.as_str(), "userId": "mei",
                    "access": "active",
                });
                assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
            })
            .unwrap();
        });
        platform.run_until_parked();
        assert_eq!(catalog.reads.load(Ordering::Relaxed), expected + 1);
        assert_eq!(calls.load(Ordering::Relaxed), expected);
        let json = prefs.get_extension_pref("cloud", "servers").unwrap();
        let stored: Vec<affine_client::ServerEntry> = serde_json::from_str(&json).unwrap();
        assert_eq!(
            stored
                .iter()
                .find(|entry| entry.base_url == scope.origin.as_str())
                .unwrap()
                .feature_names()
                .unwrap()
                .collect::<Vec<_>>(),
            ["Sync"]
        );
    }

    #[test]
    fn sign_in_probe_serves_catalog_reads_and_late_feature_access() {
        use affine_client::remote::{RemoteFuture, ServerProbe, ServerProbePort};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct Host(Catalog, Arc<AtomicUsize>);

        impl crate::state::MobileCloudHost for Host {
            fn probe_port(&mut self) -> Option<&mut dyn ServerProbePort> {
                Some(self)
            }

            fn catalog_port(&mut self) -> Option<&mut dyn affine_client::remote::CatalogPort> {
                Some(&mut self.0)
            }
        }

        impl ServerProbePort for Host {
            fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
                self.1.fetch_add(1, Ordering::Relaxed);
                Box::pin(async {
                    Ok(ServerProbe {
                        name: "Notes".into(),
                        version: "0.28.0".into(),
                        captcha_required: false,
                        capabilities: None,
                        oauth_providers: None,
                        config: Some(serde_json::json!({"features": ["Sync"]})),
                    })
                })
            }
        }

        fn use_features(shell: &mut MobileShellView) {
            shell.configure(|slots| {
                slots.server_features();
            });
        }

        for platform_kind in [PlatformKind::Android, PlatformKind::Ios] {
            for use_at_start in [true, false] {
                let platform = HeadlessPlatform::new(390, 844, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                    crate::register_mobile_fonts(cx).unwrap();
                });
                let probes = Arc::new(AtomicUsize::new(0));
                let catalog = Catalog::default();
                let window = app
                    .update(|cx| {
                        cx.open_window(WindowOptions::default(), |_, cx| {
                            cx.new(|cx| {
                                let mut state =
                                    seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-01");
                                state.cloud.set_platform(platform_kind);
                                let mut shell = MobileShellView::new(state, cx);
                                shell.set_cloud_host(Box::new(Host(
                                    catalog.clone(),
                                    probes.clone(),
                                )));
                                shell.set_native_auth_dispatch(|_, action| {
                                    assert!(matches!(action, NativeAuthAction::Email { .. }));
                                    Some(1)
                                });
                                if use_at_start {
                                    use_features(&mut shell);
                                }
                                shell
                            })
                        })
                    })
                    .unwrap();
                let scope = app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.state.open_sign_in_sheet(None, None, None, 0.0);
                            shell.state.cloud.email_field.set("lin@example.com");
                            let origin = shell
                                .state
                                .cloud
                                .selected_server_entry()
                                .unwrap()
                                .base_url
                                .parse()
                                .unwrap();
                            shell.submit_email_action(cx);
                            AccountScope {
                                origin,
                                user_id: "lin".into(),
                            }
                        })
                        .unwrap()
                });
                platform.run_until_parked();
                assert_eq!(probes.load(Ordering::Relaxed), 1);
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            assert!(shell.native_auth.request.is_some());
                            let event = serde_json::json!({
                                "type": "signedIn", "attempt": 1, "access": "active",
                                "origin": scope.origin.as_str(), "userId": scope.user_id,
                            });
                            assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                        })
                        .unwrap();
                });
                platform.run_until_parked();
                assert_eq!(catalog.reads.load(Ordering::Relaxed), 1);
                assert_eq!(probes.load(Ordering::Relaxed), 1);
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, _| use_features(shell))
                        .unwrap();
                });
                platform.run_until_parked();
                assert_eq!(probes.load(Ordering::Relaxed), 1);
                app.update(|cx| {
                    window
                        .update(cx, |shell, _, cx| {
                            shell.refresh_native_catalog(scope, false, cx);
                        })
                        .unwrap();
                });
                platform.run_until_parked();
                assert_eq!(catalog.reads.load(Ordering::Relaxed), 2);
                assert_eq!(probes.load(Ordering::Relaxed), 1);
            }
        }
    }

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
        profile_reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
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
            scope: &'a AccountScope,
        ) -> affine_client::remote::RemoteFuture<'a, affine_client::remote::AccountProfile>
        {
            self.profile_reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Box::pin(std::future::ready(Ok(
                affine_client::remote::AccountProfile {
                    id: scope.user_id.clone(),
                    email: Some("lin@example.com".into()),
                    name: Some("Lin".into()),
                    avatar_url: None,
                },
            )))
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
    fn android_sign_in_reads_profile_once_after_catalog_success() {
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
            let profile_count = catalog.profile_reads.clone();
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
                            view.state.cloud.set_platform(PlatformKind::Android);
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
            let assert_profile_count = |listed: bool| {
                assert_eq!(
                    profile_count.load(std::sync::atomic::Ordering::Relaxed),
                    usize::from(listed),
                    "{case}: profile only follows a successful catalog read"
                );
            };
            assert_profile_count(first_listed.is_some());
            for step in 1..=20 {
                drop(held_host.take());
                platform.advance_clock(half_second);
                platform.run_until_parked();
                if first_listed.is_none() && listed() {
                    first_listed = Some(step);
                }
                assert_profile_count(first_listed.is_some());
            }
            assert_eq!(first_listed, listed_at, "{case}: half seconds until listed");
            assert_eq!(
                read_count.load(std::sync::atomic::Ordering::Relaxed),
                reads,
                "{case}: reads"
            );
            if first_listed.is_some() {
                app.update(|cx| {
                    view.update(cx, |shell, _, _| {
                        let account = &shell.state.cloud.accounts[&alice];
                        assert_eq!(account.email, "lin@example.com", "{case}");
                        assert_eq!(account.display_name, "Lin", "{case}");
                    })
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn android_restore_lists_locked_and_expired_accounts_on_their_server() {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        Application::with_platform(platform).run_embedded(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| {
                        let mut state =
                            seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
                        state.cloud.set_platform(PlatformKind::Android);
                        state
                            .cloud
                            .registry
                            .add_self_hosted_server("srv-17", "https://team.example.com", None)
                            .unwrap();
                        MobileShellView::new(state, cx)
                    })
                })
                .unwrap();
            window
                .update(cx, |shell, _, cx| {
                    for (user, access, expected) in [
                        ("locked", "vault_locked", AccountAccess::VaultLocked),
                        ("expired", "reauth_required", AccountAccess::ReauthRequired),
                    ] {
                        let scope = AccountScope {
                            origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
                            user_id: user.into(),
                        };
                        let event = serde_json::json!({
                            "type": "account", "origin": scope.origin.as_str(),
                            "userId": scope.user_id, "access": access, "restored": true,
                        });
                        assert!(shell.apply_native_cloud_event(&event.to_string(), cx));
                        let account = &shell.state.cloud.accounts[&scope];
                        assert_eq!(account.server_id, "srv-17");
                        assert_eq!(account.access, expected);
                    }
                })
                .unwrap();
        });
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

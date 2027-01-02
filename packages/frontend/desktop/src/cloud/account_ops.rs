//! Cloud account quota, active device sessions, and workspace sync-reset actions.

use std::{cell::RefCell, rc::Rc};

use affine_client::{
    auth::AccountAccess,
    remote::{AccountSecurity as AccountSignInMeta, Quota, RemoteError, SessionInfo},
};
use affine_store::AccountScope;
use ui::Context;

use super::{DesktopCloudServices, controller::DesktopCloud};
use crate::{DesktopShellView, doc_store::WorkspaceKind};

pub(super) fn services_mut(
    services: &mut Rc<RefCell<Box<dyn DesktopCloudServices>>>,
) -> Result<&mut (dyn DesktopCloudServices + 'static), RemoteError> {
    Rc::get_mut(services)
        .map(|services| services.get_mut().as_mut())
        .ok_or(RemoteError::TransientNetwork)
}

/// Cached quota and active-session state for one signed-in cloud account.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountSecurityState {
    pub quota: Option<Quota>,
    pub quota_loading: bool,
    pub quota_error: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub sessions_loaded: bool,
    pub sessions_loading: bool,
    pub sessions_error: Option<String>,
    pub revoking_session_id: Option<String>,
    pub revoking_all: bool,
}

/// An account action that waits for a background read: the account settings facts, the billing of
/// a settings page, or the capabilities of a server. Each action keeps the account sign-in
/// generation from the time that the user asked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeferredAccountAction {
    SignOut {
        generation: Option<u64>,
    },
    RevokeSession {
        session_id: String,
        generation: Option<u64>,
    },
    RevokeCurrentSession {
        generation: Option<u64>,
        session_epoch: Option<u64>,
    },
    RevokeAllSessions {
        generation: Option<u64>,
        session_epoch: Option<u64>,
    },
}

impl DeferredAccountAction {
    fn generation(&self) -> Option<u64> {
        match self {
            Self::SignOut { generation }
            | Self::RevokeSession { generation, .. }
            | Self::RevokeCurrentSession { generation, .. }
            | Self::RevokeAllSessions { generation, .. } => *generation,
        }
    }
}

/// The error of a read that ends the session of the account.
fn session_end<T>(result: &Option<Result<T, RemoteError>>) -> Option<RemoteError> {
    match result {
        Some(Err(error @ (RemoteError::SessionExpired | RemoteError::AccountDeleted))) => {
            Some(error.clone())
        }
        _ => None,
    }
}

impl DesktopCloud {
    pub(super) fn publish_account_security(&self, state: &mut super::DesktopCloudState) {
        state.session_ids =
            affine_client::collect_btree_map(state.access.keys().filter_map(|scope| {
                self.coordinator
                    .session_id(scope)
                    .map(|id| (scope.clone(), id.to_owned()))
            }));
        state.pending_local_cleanup =
            affine_client::collect_btree_map(state.access.keys().filter_map(|scope| {
                self.coordinator
                    .pending_local_cleanup(scope)
                    .map(|pending| (scope.clone(), pending.epoch))
            }));
        state
            .account_security
            .retain(|scope, _| self.coordinator.access(scope) != AccountAccess::SignedOut);
        state
            .settings
            .retain_active(|scope| self.coordinator.access(scope) == AccountAccess::Active);
    }

    pub(super) async fn fetch_quota(&mut self, scope: &AccountScope) -> Result<Quota, RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?.quota(scope).await
    }

    pub(super) async fn fetch_sessions(
        &mut self,
        scope: &AccountScope,
    ) -> Result<Vec<SessionInfo>, RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?.sessions(scope).await
    }

    pub(super) async fn revoke_session(
        &mut self,
        scope: &AccountScope,
        session_id: &str,
    ) -> Result<(), RemoteError> {
        if self.coordinator.access(scope) == AccountAccess::SignedOut {
            return Err(RemoteError::SessionExpired);
        }
        services_mut(&mut self.services)?
            .sign_out(scope, session_id)
            .await
    }
}

impl super::DesktopCloudState {
    pub(crate) fn current_session_id(&self, scope: &AccountScope) -> Option<&str> {
        self.session_ids.get(scope).map(String::as_str)
    }
}

pub(super) fn format_revoke_error(error: &RemoteError, all_devices: bool) -> String {
    if all_devices && matches!(error, RemoteError::SessionExpired) {
        return "Your session has expired. Other devices may still be signed in. Please sign in again and retry.".to_owned();
    }
    format_account_security_error(error)
}

pub(super) fn format_account_security_error(error: &RemoteError) -> String {
    match error {
        RemoteError::Protocol(_) => {
            "The server returned an unexpected response. Please try again.".to_owned()
        }
        RemoteError::TransientNetwork => {
            "Network temporarily unavailable. Please try again.".to_owned()
        }
        RemoteError::RateLimited { .. } => {
            "Too many requests. Please wait a moment and try again.".to_owned()
        }
        RemoteError::SessionExpired => "Your session has expired. Please sign in again.".to_owned(),
        RemoteError::PermissionRevoked => {
            "You no longer have permission to perform this action.".to_owned()
        }
        RemoteError::ReadOnly => "This account resource is read-only.".to_owned(),
        other => other.to_string(),
    }
}

impl DesktopShellView {
    pub(crate) fn apply_account_security_result(
        &mut self,
        scope: AccountScope,
        expected_generation: Option<u64>,
        quota: Option<Result<Quota, RemoteError>>,
        sessions: Option<Result<Vec<SessionInfo>, RemoteError>>,
        sign_in: Option<Result<AccountSignInMeta, RemoteError>>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.access(&scope) != AccountAccess::Active
            || self.cloud.auth_generation(&scope) != expected_generation
        {
            self.cloud.account_security.remove(&scope);
            self.cloud.settings.forget(&scope);
            cx.notify();
            return;
        }
        if let Some(result) = sign_in {
            self.cloud.settings.apply_sign_in(&scope, result);
        }
        let entry = self.cloud.account_security.entry(scope).or_default();
        if let Some(res) = quota {
            entry.quota_loading = false;
            match res {
                Ok(q) => {
                    entry.quota = Some(q);
                    entry.quota_error = None;
                }
                Err(error) => entry.quota_error = Some(format_account_security_error(&error)),
            }
        }
        if let Some(res) = sessions {
            entry.sessions_loading = false;
            match res {
                Ok(list) => {
                    entry.sessions = list;
                    entry.sessions_loaded = true;
                    entry.sessions_error = None;
                }
                Err(error) => {
                    entry.sessions_error = Some(format_account_security_error(&error));
                }
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn apply_revoke_session_result(
        &mut self,
        scope: AccountScope,
        session_id: &str,
        expected_generation: Option<u64>,
        result: Result<(), RemoteError>,
        cx: &mut Context<Self>,
    ) {
        let expected_origin = super::AuthErrorOrigin {
            generation: expected_generation,
            session_epoch: self.cloud.session_epochs.get(&scope).copied(),
        };
        self.apply_revoke_session_result_with_origin(
            scope,
            session_id,
            expected_origin,
            result,
            cx,
        );
    }

    fn apply_revoke_session_result_with_origin(
        &mut self,
        scope: AccountScope,
        session_id: &str,
        expected_origin: super::AuthErrorOrigin,
        result: Result<(), RemoteError>,
        cx: &mut Context<Self>,
    ) {
        if self.cloud.access(&scope) != AccountAccess::Active
            || self.cloud.auth_origin(&scope) != expected_origin
        {
            self.cloud.account_security.remove(&scope);
            cx.notify();
            return;
        }
        let entry = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        entry.revoking_session_id = None;
        match result {
            Ok(()) => {
                entry.sessions.retain(|s| s.id != session_id);
                entry.sessions_error = None;
            }
            Err(error) => {
                entry.sessions_error = Some(format_account_security_error(&error));
                self.forward_cloud_remote_error(
                    &scope,
                    expected_origin,
                    super::RemoteErrorScope::SessionOnly,
                    &error,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Load missing quota, active-device sessions, and sign-in facts (email and password state)
    /// for `scope` inside one `run_cloud` pass so concurrent initial requests never contend on
    /// `cloud_runtime`.
    pub fn fetch_account_security(
        &mut self,
        scope: AccountScope,
        want_quota: bool,
        want_sessions: bool,
        want_sign_in: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.cloud_available() || self.cloud.access(&scope) != AccountAccess::Active {
            return;
        }
        if self.cloud_runtime.is_none() {
            // Another account action holds the runtime. Clearing the asked errors lets the page
            // load them again once the runtime is back, so a Retry is never lost.
            let state = self
                .cloud
                .account_security
                .entry(scope.clone())
                .or_default();
            let mut cleared = want_quota && state.quota_error.take().is_some();
            cleared |= want_sessions && state.sessions_error.take().is_some();
            cleared |= want_sign_in && self.cloud.settings.clear_sign_in_error(&scope);
            if cleared {
                cx.notify();
            }
            return;
        }
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        let need_quota = want_quota && !state.quota_loading;
        let need_sessions = want_sessions && !state.sessions_loading;
        let need_sign_in = want_sign_in && self.cloud.settings.begin_sign_in(&scope);
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        if !need_quota && !need_sessions && !need_sign_in {
            return;
        }
        if need_quota {
            state.quota_loading = true;
            state.quota_error = None;
        }
        if need_sessions {
            state.sessions_loading = true;
            state.sessions_error = None;
        }
        let expected_origin = self.cloud.auth_origin(&scope);
        let expected_generation = expected_origin.generation;
        cx.notify();
        let task_scope = scope.clone();
        self.cloud.background_read = true;
        self.run_cloud(
            async move |cloud| {
                let quota = if need_quota {
                    Some(cloud.fetch_quota(&task_scope).await)
                } else {
                    None
                };
                let sessions = if need_sessions {
                    Some(cloud.fetch_sessions(&task_scope).await)
                } else {
                    None
                };
                let sign_in = if need_sign_in {
                    Some(cloud.sign_in_meta(&task_scope).await)
                } else {
                    None
                };
                Ok((quota, sessions, sign_in))
            },
            move |this, (quota, sessions, sign_in), cx| {
                this.cloud.background_read = false;
                // A read that the server refuses for the session ends the session. The actions
                // that wait for the read do not run then.
                let session_ends = [
                    session_end(&quota),
                    session_end(&sessions),
                    session_end(&sign_in),
                ];
                let ended =
                    super::remote_error::most_severe_auth_error(session_ends.iter().flatten())
                        .cloned()
                        .filter(|_| {
                            this.cloud.access(&scope) == AccountAccess::Active
                                && this.cloud.auth_origin(&scope) == expected_origin
                        });
                this.apply_account_security_result(
                    scope.clone(),
                    expected_generation,
                    quota,
                    sessions,
                    sign_in,
                    cx,
                );
                if ended.is_some() {
                    this.drop_deferred_account_action(&scope);
                }
                this.run_deferred_account_action(cx);
                if let Some(error) = ended {
                    let _ = this.cloud_remote_error_from_origin(
                        scope,
                        Some(expected_origin),
                        None,
                        error,
                        cx,
                    );
                }
            },
            cx,
        );
    }

    /// Whether an account action that the user starts has to wait for another one. A background
    /// read makes no action wait.
    pub(crate) fn cloud_action_busy(&self) -> bool {
        (self.cloud.busy && !self.cloud.background_read) || self.deferred_account_action()
    }

    /// Whether an account action waits for the runtime while its account stays signed in with
    /// the same sign-in. An expired session or a new sign-in drops the action.
    fn deferred_account_action(&self) -> bool {
        self.cloud
            .deferred_sign_out
            .as_ref()
            .is_some_and(|(scope, action)| {
                self.cloud.access(scope) == AccountAccess::Active
                    && self.cloud.auth_generation(scope) == action.generation()
            })
    }

    /// Keep `action` until a background read gives the runtime back. An action that still waits
    /// keeps its place, and the new action does not wait.
    pub(super) fn defer_account_action(
        &mut self,
        scope: AccountScope,
        action: DeferredAccountAction,
    ) -> bool {
        if self.deferred_account_action() {
            return false;
        }
        if let Some((stale, _)) = self.cloud.deferred_sign_out.clone() {
            self.drop_deferred_account_action(&stale);
        }
        self.cloud.deferred_sign_out = Some((scope, action));
        true
    }

    /// Drop the action that waits for `scope`, and the busy state of its device row.
    pub(super) fn drop_deferred_account_action(
        &mut self,
        scope: &AccountScope,
    ) -> Option<DeferredAccountAction> {
        let (scope, action) = self
            .cloud
            .deferred_sign_out
            .take_if(|(queued, _)| queued == scope)?;
        match &action {
            DeferredAccountAction::RevokeSession { .. } => {
                if let Some(state) = self.cloud.account_security.get_mut(&scope) {
                    state.revoking_session_id = None;
                }
            }
            DeferredAccountAction::RevokeCurrentSession { .. }
            | DeferredAccountAction::RevokeAllSessions { .. } => {
                if let Some(state) = self.cloud.account_security.get_mut(&scope) {
                    state.revoking_all = false;
                }
            }
            DeferredAccountAction::SignOut { .. } => {}
        }
        Some(action)
    }

    /// Start the action that waited for the runtime, if its account keeps the same sign-in.
    pub(super) fn run_deferred_account_action(&mut self, cx: &mut Context<Self>) {
        let live = self.deferred_account_action();
        let Some((scope, _)) = self.cloud.deferred_sign_out.clone() else {
            return;
        };
        match self.drop_deferred_account_action(&scope) {
            Some(DeferredAccountAction::SignOut { .. }) if live => {
                self.sign_out_cloud(scope, None, cx);
            }
            Some(DeferredAccountAction::RevokeSession { session_id, .. }) if live => {
                self.start_revoke_session(scope, session_id, cx);
            }
            Some(DeferredAccountAction::RevokeCurrentSession { session_epoch, .. }) if live => {
                self.revoke_current_cloud_session(scope, session_epoch, None, cx);
            }
            Some(DeferredAccountAction::RevokeAllSessions { session_epoch, .. }) if live => {
                self.revoke_all_cloud_sessions(scope, session_epoch, None, cx);
            }
            _ => cx.notify(),
        }
    }

    /// Sign `scope` out now, or as soon as a background read gives the runtime back.
    pub(crate) fn request_sign_out(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        if self.cloud_runtime.is_none() && self.cloud.background_read {
            let generation = self.cloud.auth_generation(&scope);
            self.defer_account_action(scope, DeferredAccountAction::SignOut { generation });
            cx.notify();
        } else {
            self.sign_out_cloud(scope, None, cx);
        }
    }

    /// Load storage quota for `scope` unless it is already loading.
    pub fn fetch_account_quota(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.fetch_account_security(scope, true, false, false, cx);
    }

    /// Load signed-in sessions / devices for `scope` unless already loading.
    pub fn fetch_account_sessions(&mut self, scope: AccountScope, cx: &mut Context<Self>) {
        self.fetch_account_security(scope, false, true, false, cx);
    }

    /// Revoke one device session. If `session_id` matches the active local session, route through
    /// the standard `sign_out_cloud` flow so unsynced changes and local credentials clear cleanly.
    pub fn revoke_account_session(
        &mut self,
        scope: AccountScope,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        self.revoke_account_session_for_epoch(scope, session_id, None, false, cx);
    }

    pub(crate) fn revoke_account_session_for_epoch(
        &mut self,
        scope: AccountScope,
        session_id: String,
        expected_epoch: Option<u64>,
        marked_current: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(expected) = expected_epoch
            && self.cloud.session_epochs.get(&scope).copied() != Some(expected)
        {
            return;
        }
        let listed_current = self.cloud.account_security.get(&scope).is_some_and(|sec| {
            sec.sessions
                .iter()
                .any(|sess| sess.id == session_id && sess.current)
        });
        let is_current = marked_current
            || listed_current
            || self
                .cloud
                .current_session_id(&scope)
                .is_some_and(|id| !id.is_empty() && id == session_id.as_str());
        if is_current {
            self.request_guarded_revoke(scope, expected_epoch, false, cx);
            return;
        }
        if !self.cloud_available()
            || self.cloud.access(&scope) != AccountAccess::Active
            || (self.cloud.account_security.get(&scope))
                .is_some_and(|state| state.revoking_session_id.is_some() || state.revoking_all)
        {
            return;
        }
        if self.cloud_runtime.is_some() {
            self.start_revoke_session(scope, session_id, cx);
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
        let action = DeferredAccountAction::RevokeSession {
            session_id: session_id.clone(),
            generation,
        };
        if self.defer_account_action(scope.clone(), action) {
            let state = self.cloud.account_security.entry(scope).or_default();
            state.revoking_session_id = Some(session_id);
            state.sessions_error = None;
        }
        cx.notify();
    }

    fn start_revoke_session(
        &mut self,
        scope: AccountScope,
        session_id: String,
        cx: &mut Context<Self>,
    ) {
        let state = self
            .cloud
            .account_security
            .entry(scope.clone())
            .or_default();
        state.revoking_session_id = Some(session_id.clone());
        state.sessions_error = None;
        let expected_origin = self.cloud.auth_origin(&scope);
        cx.notify();
        let task_scope = scope.clone();
        let task_id = session_id.clone();
        self.run_cloud(
            async move |cloud| Ok(cloud.revoke_session(&task_scope, &task_id).await),
            move |this, result, cx| {
                this.apply_revoke_session_result_with_origin(
                    scope,
                    &session_id,
                    expected_origin,
                    result,
                    cx,
                );
            },
            cx,
        );
    }

    /// Whether the active workspace is a cloud workspace whose host sync session can be reset.
    pub(crate) fn can_reset_active_workspace_sync(&self) -> bool {
        if self.state.store.is_readonly_sqlite()
            || self.state.store.active_workspace().kind != WorkspaceKind::Cloud
        {
            return false;
        }
        let ws_id = &self.state.store.active_workspace().id;
        self.cloud.active_cloud_binding(ws_id).is_some()
    }

    /// Reset per-document sync tracking on the active cloud workspace session and trigger a fresh
    /// remote inventory & document sync pull without dropping unsynced local writes.
    pub fn reset_active_workspace_sync(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_reset_active_workspace_sync() {
            return false;
        }
        self.sync_editors(cx);
        let now_ms = self.cloud_now_ms();
        let active_ws_id = self.state.store.active_workspace().id.clone();
        let visible_docs = self.state.visible_doc_ids();
        let Some(binding) = self
            .cloud
            .binding
            .as_mut()
            .filter(|b| b.shell_id == active_ws_id)
        else {
            return false;
        };
        let Ok(mut session) = binding.session.lock() else {
            return false;
        };
        if session.reset_sync(&visible_docs, now_ms).is_err() {
            return false;
        }
        drop(session);
        #[cfg(target_arch = "wasm32")]
        {
            binding.web_root_revision = None;
            binding.web_doc_revisions.clear();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cloud.projected = Default::default();
        }
        self.state.modal = None;
        // Read the published documents and the member names of the workspace again too.
        self.cloud.doc_facts.forget_reads();
        self.sync_cloud_doc_facts(cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![cfg(not(target_family = "wasm"))]
    use std::{
        cell::{Cell, RefCell},
        future::poll_fn,
        task::{Poll, Waker},
    };

    use affine_client::{
        ClientError,
        auth::{
            AccountCredentials, AuthEffect, CredentialVault, StoredCredential, VaultError,
            VaultFuture,
        },
        enable_cloud::SourceFuture,
        host::PlatformKind,
        remote::{
            AccountMail, AccountPort, AccountProfile, CaptchaProof, CatalogPort, LoginExchange,
            LoginPreflight, OAuthStart, RefreshAttempt, RefreshCredential, RemoteFuture,
            RemoteWorkspace, ServerProbe, ServerProbePort, SessionCredentials, SessionGrant,
            SessionPort, UserSettings, UserSettingsPatch, UserSettingsPort, WorkspaceQuota,
            WorkspaceSettingsPort, WorkspaceSharing, WorkspaceSharingPatch,
        },
    };
    use affine_store::CanonicalOrigin;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DesktopAppState,
        cloud::{
            CloudDialog, DesktopCloud, DesktopCloudHost, DesktopCloudWorkspace, DesktopMigration,
        },
        editor_host::tests::open_test_shell,
    };

    pub(crate) fn origin() -> CanonicalOrigin {
        CanonicalOrigin::parse("https://app.affine.pro").expect("origin")
    }

    pub(crate) fn scope() -> AccountScope {
        AccountScope {
            origin: origin(),
            user_id: "lin".into(),
        }
    }

    fn session(id: &str) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            device_name: None,
            platform: None,
            app_version: None,
            last_seen_at_ms: None,
            expires_at_ms: None,
            current: id == "sess-1",
        }
    }

    /// One signed-in account whose quota answer waits while `quota_held` is `true`.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) credentials: RefCell<Option<AccountCredentials>>,
        /// The record of a second account of the vault.
        pub(crate) second: RefCell<Option<AccountCredentials>>,
        quota_held: RefCell<(bool, Option<Waker>)>,
        quota_error: RefCell<Option<RemoteError>>,
        sign_outs: RefCell<Vec<String>>,
        sign_out_error: RefCell<Option<RemoteError>>,
        revoke_all_calls: Cell<usize>,
        revoke_all_error: RefCell<Option<RemoteError>>,
        fail_vault_remove: Cell<bool>,
        write_snapshot: RefCell<crate::cloud::PendingWriteSnapshot>,
        on_save_local_copy_snapshot: RefCell<Option<crate::cloud::PendingWriteSnapshot>>,
        probes: Cell<usize>,
        /// The account that the browser cookie names.
        pub(crate) cookie: RefCell<Option<AccountScope>>,
        /// Requests to the session endpoint and their answers (the user, else the error).
        pub(crate) session_checks: Cell<usize>,
        pub(crate) session_answers:
            RefCell<std::collections::VecDeque<Result<String, RemoteError>>>,
        pub(crate) session_held: RefCell<(bool, Option<Waker>)>,
        pub(crate) catalog_reads: Cell<usize>,
        /// The workspaces that the catalog lists, and whether its answer waits.
        pub(crate) catalog: RefCell<Vec<RemoteWorkspace>>,
        pub(crate) catalog_held: RefCell<(bool, Option<Waker>)>,
        /// The next answers of the profile read and of the workspace list read.
        pub(crate) profile_errors: RefCell<std::collections::VecDeque<RemoteError>>,
        pub(crate) list_errors: RefCell<std::collections::VecDeque<RemoteError>>,
        /// The workspaces that the host opened, and whether an open waits.
        pub(crate) opened: RefCell<Vec<String>>,
        pub(crate) open_held: RefCell<(bool, Option<Waker>)>,
        /// The workspaces whose replica the host closed.
        pub(crate) closed: RefCell<Vec<String>>,
        /// The server refuses the connection of the replica until a resume of its account.
        pub(crate) replica_refused: Cell<bool>,
        pub(crate) replica_stopped: Cell<bool>,
        pub(crate) signed_out: RefCell<std::collections::BTreeSet<AccountScope>>,
        pub(crate) effects: RefCell<Vec<AuthEffect>>,
        /// Whether each replica tick let `lin` send in workspace `ws-1`.
        pub(crate) ticks: RefCell<Vec<bool>>,
        /// The record that another tab stores while the session check is out.
        sign_in_during_check: RefCell<Option<AccountCredentials>>,
    }

    #[derive(Clone)]
    pub(crate) struct Ports(pub(crate) Rc<Fake>);

    fn read_only<'a, T: 'a>() -> RemoteFuture<'a, T> {
        Box::pin(async { Err(RemoteError::ReadOnly) })
    }

    impl SessionPort for Ports {
        fn preflight<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, LoginPreflight> {
            read_only()
        }
        fn send_verification_code<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, String> {
            read_only()
        }
        fn send_magic_link<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: Option<&'a str>,
            _: Option<CaptchaProof>,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn start_oauth<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: &'a str,
            _: &'a str,
        ) -> RemoteFuture<'a, OAuthStart> {
            read_only()
        }
        fn exchange<'a>(
            &'a mut self,
            _: &'a CanonicalOrigin,
            _: LoginExchange,
        ) -> RemoteFuture<'a, SessionGrant> {
            read_only()
        }
        fn refresh<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            attempt: RefreshAttempt,
        ) -> RemoteFuture<'a, SessionGrant> {
            if !matches!(attempt.credential, RefreshCredential::Cookie) {
                return read_only();
            }
            let fake = self.0.clone();
            fake.session_checks.set(fake.session_checks.get() + 1);
            Box::pin(async move {
                poll_fn(|cx| {
                    let mut held = fake.session_held.borrow_mut();
                    if held.0 {
                        held.1 = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                    Poll::Ready(())
                })
                .await;
                if let Some(record) = fake.sign_in_during_check.borrow_mut().take() {
                    *fake.credentials.borrow_mut() = Some(record);
                }
                let answer = fake.session_answers.borrow_mut().pop_front();
                if scope.user_id.is_empty() {
                    // A probe without a user: the server sets the cookie of a live session, and
                    // the answer names no account that the probe asked for.
                    let user = answer.unwrap_or(Err(RemoteError::SessionExpired))?;
                    *fake.cookie.borrow_mut() = Some(AccountScope {
                        origin: scope.origin.clone(),
                        user_id: user,
                    });
                    return Err(RemoteError::SessionExpired);
                }
                let user = answer.unwrap_or_else(|| Ok(scope.user_id.clone()))?;
                Ok(SessionGrant {
                    scope: AccountScope {
                        origin: scope.origin.clone(),
                        user_id: user,
                    },
                    session: session(""),
                    credentials: SessionCredentials::Cookie,
                })
            })
        }
        fn sign_out<'a>(&'a mut self, _: &'a AccountScope, id: &'a str) -> RemoteFuture<'a, ()> {
            self.0.sign_outs.borrow_mut().push(id.to_owned());
            let err = self.0.sign_out_error.borrow().clone();
            Box::pin(async move { err.map_or(Ok(()), Err) })
        }
        fn revoke_all_sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            self.0
                .revoke_all_calls
                .set(self.0.revoke_all_calls.get() + 1);
            let err = self.0.revoke_all_error.borrow().clone();
            Box::pin(async move { err.map_or(Ok(()), Err) })
        }
        fn sessions<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
            Box::pin(async { Ok(vec![session("sess-1"), session("sess-2")]) })
        }
    }

    impl CatalogPort for Ports {
        fn list_workspaces<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
            self.0.catalog_reads.set(self.0.catalog_reads.get() + 1);
            let fake = self.0.clone();
            Box::pin(async move {
                poll_fn(|cx| {
                    let mut held = fake.catalog_held.borrow_mut();
                    if held.0 {
                        held.1 = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                    Poll::Ready(())
                })
                .await;
                match fake.list_errors.borrow_mut().pop_front() {
                    Some(error) => Err(error),
                    None => Ok(fake.catalog.borrow().clone()),
                }
            })
        }
        fn create_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Option<Vec<u8>>,
        ) -> RemoteFuture<'a, RemoteWorkspace> {
            read_only()
        }
        fn delete_workspace<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn account_profile<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountProfile> {
            let error = self.0.profile_errors.borrow_mut().pop_front();
            Box::pin(async {
                error.map_or(Ok(()), Err)?;
                Ok(AccountProfile {
                    id: "lin".into(),
                    email: Some("lin@example.com".into()),
                    name: None,
                    avatar_url: None,
                })
            })
        }
        fn quota<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, Quota> {
            let fake = self.0.clone();
            Box::pin(poll_fn(move |cx| {
                let mut held = fake.quota_held.borrow_mut();
                if held.0 {
                    held.1 = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                Poll::Ready(match fake.quota_error.borrow().clone() {
                    Some(error) => Err(error),
                    None => Ok(Quota {
                        storage_used_bytes: 1,
                        storage_limit_bytes: Some(10),
                    }),
                })
            }))
        }
    }

    impl ServerProbePort for Ports {
        fn probe<'a>(&'a mut self, _: &'a CanonicalOrigin) -> RemoteFuture<'a, ServerProbe> {
            self.0.probes.set(self.0.probes.get() + 1);
            Box::pin(async {
                Ok(ServerProbe {
                    name: "AFFiNE Cloud".into(),
                    version: "0.27.5".into(),
                    captcha_required: false,
                    capabilities: None,
                    oauth_providers: None,
                    config: None,
                })
            })
        }
    }

    impl UserSettingsPort for Ports {
        fn user_settings<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, UserSettings> {
            read_only()
        }
        fn update_user_settings<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: UserSettingsPatch,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
    }

    impl AccountPort for Ports {
        fn account_security<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> RemoteFuture<'a, AccountSignInMeta> {
            read_only()
        }
        fn rename_account<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, AccountProfile> {
            read_only()
        }
        fn upload_avatar<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: Vec<u8>,
        ) -> RemoteFuture<'a, AccountProfile> {
            read_only()
        }
        fn remove_avatar<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn send_account_mail<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: AccountMail,
        ) -> RemoteFuture<'a, ()> {
            read_only()
        }
        fn delete_account<'a>(&'a mut self, _: &'a AccountScope) -> RemoteFuture<'a, ()> {
            read_only()
        }
    }

    impl WorkspaceSettingsPort for Ports {
        fn workspace_quota<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceQuota> {
            read_only()
        }
        fn workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            read_only()
        }
        fn update_workspace_sharing<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: WorkspaceSharingPatch,
        ) -> RemoteFuture<'a, WorkspaceSharing> {
            read_only()
        }
    }

    impl CredentialVault for Ports {
        fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
            let (first, second) = (self.0.credentials.borrow(), self.0.second.borrow());
            let accounts = (first.iter().chain(second.iter()))
                .map(|c| c.scope.clone())
                .collect();
            Box::pin(async move { Ok(accounts) })
        }
        fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
            let record = (self.0.credentials.borrow().clone())
                .filter(|r| &r.scope == scope)
                .or_else(|| (self.0.second.borrow().clone()).filter(|r| &r.scope == scope));
            Box::pin(async move { record.ok_or(VaultError::NotFound) })
        }
        fn compare_and_swap(
            &mut self,
            expected: Option<u64>,
            record: AccountCredentials,
        ) -> VaultFuture<'_, ()> {
            let second = (self.0.second.borrow().as_ref())
                .is_some_and(|second| second.scope == record.scope);
            let mut stored = if second {
                self.0.second.borrow_mut()
            } else {
                self.0.credentials.borrow_mut()
            };
            let current = (stored.as_ref())
                .filter(|current| current.scope == record.scope)
                .map(|current| current.generation);
            if current != expected {
                return Box::pin(async move { Err(VaultError::GenerationConflict { current }) });
            }
            *stored = Some(record);
            Box::pin(async { Ok(()) })
        }
        fn remove<'a>(&'a mut self, _: &'a AccountScope, _: u64) -> VaultFuture<'a, ()> {
            if self.0.fail_vault_remove.get() {
                return Box::pin(async { Err(VaultError::TemporarilyUnavailable) });
            }
            *self.0.credentials.borrow_mut() = None;
            Box::pin(async { Ok(()) })
        }
        fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
            let marked = self.0.signed_out.borrow().contains(scope);
            Box::pin(async move { Ok(marked) })
        }
        fn set_signed_out<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            signed_out: bool,
        ) -> VaultFuture<'a, ()> {
            let mut marks = self.0.signed_out.borrow_mut();
            if signed_out {
                marks.insert(scope.clone());
            } else {
                marks.remove(scope);
            }
            Box::pin(async { Ok(()) })
        }
    }

    impl DesktopCloudHost for Ports {
        fn web_cookie_scope(&self) -> Option<AccountScope> {
            self.0.cookie.borrow().clone()
        }
        fn close_web_workspace(&mut self, _: &AccountScope, id: &str) {
            self.0.closed.borrow_mut().push(id.to_owned());
        }
        fn tick_web_workspace(
            &mut self,
            _: Option<(&AccountScope, &str, &[String])>,
            sends: &dyn Fn(&AccountScope, &str) -> bool,
            _: i64,
        ) -> Vec<(AccountScope, Option<String>, RemoteError)> {
            self.0.ticks.borrow_mut().push(sends(&scope(), "ws-1"));
            let refused = self.0.replica_refused.get() && !self.0.replica_stopped.get();
            if refused {
                vec![(scope(), None, RemoteError::SessionExpired)]
            } else {
                Vec::new()
            }
        }
        fn apply_account_effect<'a>(
            &'a mut self,
            effect: AuthEffect,
            _: i64,
        ) -> SourceFuture<'a, ()> {
            self.0.effects.borrow_mut().push(effect.clone());
            match &effect {
                AuthEffect::ResumeSync { .. } => {
                    self.0.replica_refused.set(false);
                    self.0.replica_stopped.set(false);
                }
                AuthEffect::StopSync { .. } => self.0.replica_stopped.set(true),
                _ => {}
            }
            if matches!(effect, AuthEffect::SaveLocalCopy { .. })
                && let Some(next) = self.0.on_save_local_copy_snapshot.borrow_mut().take()
            {
                *self.0.write_snapshot.borrow_mut() = next;
            }
            Box::pin(async { Ok(()) })
        }
        fn pending_changes<'a>(&'a mut self, _: &'a AccountScope) -> SourceFuture<'a, usize> {
            let count = self.0.write_snapshot.borrow().pending_count;
            Box::pin(async move { Ok(count) })
        }
        fn pending_write_snapshot<'a>(
            &'a mut self,
            _: &'a AccountScope,
        ) -> SourceFuture<'a, crate::cloud::PendingWriteSnapshot> {
            let snap = self.0.write_snapshot.borrow().clone();
            Box::pin(async move { Ok(snap) })
        }
        fn open_workspace<'a>(
            &'a mut self,
            scope: &'a AccountScope,
            id: &'a str,
        ) -> SourceFuture<'a, DesktopCloudWorkspace> {
            let listed = self.0.catalog.borrow().iter().any(|w| w.id == id);
            if listed {
                self.0.opened.borrow_mut().push(id.to_owned());
            }
            let fake = self.0.clone();
            Box::pin(async move {
                poll_fn(|cx| {
                    let mut held = fake.open_held.borrow_mut();
                    if held.0 {
                        held.1 = Some(cx.waker().clone());
                        return Poll::Pending;
                    }
                    Poll::Ready(())
                })
                .await;
                if !listed {
                    return Err(ClientError::Host("no replica".into()));
                }
                crate::cloud::web_replica::web_cloud_workspace(
                    scope,
                    id,
                    Default::default(),
                    [],
                    [],
                    0,
                )
            })
        }
        fn prepare_migration<'a>(
            &'a mut self,
            _: &'a AccountScope,
            _: &'a str,
            _: &'a str,
        ) -> SourceFuture<'a, DesktopMigration> {
            Box::pin(async { Err(ClientError::Host("no move".into())) })
        }
        fn oauth_redirect_uri(&mut self) -> SourceFuture<'_, String> {
            Box::pin(async { Ok("http://127.0.0.1/oauth".into()) })
        }
        fn open_authorization_url<'a>(
            &'a mut self,
            _: &'a str,
            _: &'a str,
        ) -> SourceFuture<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    pub(crate) struct Harness {
        pub(crate) fake: Rc<Fake>,
        pub(crate) platform: Rc<ui::HeadlessPlatform>,
        app: ui::ApplicationHandle,
        handle: ui::WindowHandle<DesktopShellView>,
        _window: ui::HeadlessWindow,
    }

    impl Harness {
        /// A shell with one signed-in account whose quota read holds the runtime.
        fn reading(quota_error: Option<RemoteError>) -> Self {
            let fake = Rc::new(Fake::default());
            *fake.quota_error.borrow_mut() = quota_error;
            *fake.credentials.borrow_mut() = Some(AccountCredentials {
                scope: scope(),
                generation: 1,
                session_epoch: 1,
                session: session("sess-1"),
                credential: StoredCredential::Tokens {
                    access_token: "a".into(),
                    refresh_token: "r".into(),
                    access_expires_at_ms: None,
                },
                session_expired: false,
                pending_refresh: None,
            });
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let harness = Self {
                fake: fake.clone(),
                platform,
                app,
                handle,
                _window: window,
            };
            harness.shell(|view, cx| {
                let ports = Ports(fake);
                view.attach_cloud(
                    DesktopCloud::new(
                        PlatformKind::Desktop,
                        origin(),
                        Box::new(ports.clone()),
                        Box::new(ports.clone()),
                        Box::new(ports),
                    ),
                    cx,
                );
            });
            harness.platform.run_until_parked();
            harness.fake.quota_held.borrow_mut().0 = true;
            harness.shell(|view, cx| view.fetch_account_security(scope(), true, true, false, cx));
            harness.platform.run_until_parked();
            harness.shell(|view, _| {
                assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
                assert!(view.cloud.background_read && view.cloud_runtime.is_none());
            });
            harness
        }

        /// A Web Desktop shell whose vault holds `record` and whose browser cookie names
        /// `cookie`. The first session check waits while `held` is `true`.
        pub(crate) fn web(
            record: Option<AccountCredentials>,
            cookie: Option<&str>,
            held: bool,
        ) -> Self {
            let fake = Fake::default();
            *fake.credentials.borrow_mut() = record;
            *fake.cookie.borrow_mut() = cookie.map(|user| AccountScope {
                origin: origin(),
                user_id: user.into(),
            });
            fake.session_held.borrow_mut().0 = held;
            Self::web_with(Rc::new(fake))
        }

        pub(crate) fn web_with(fake: Rc<Fake>) -> Self {
            Self::web_with_cloud(fake, |cloud| cloud)
        }

        /// A Web Desktop shell whose cloud `configure` prepares before the shell attaches it.
        pub(crate) fn web_with_cloud(
            fake: Rc<Fake>,
            configure: impl FnOnce(DesktopCloud) -> DesktopCloud,
        ) -> Self {
            Self::with_cloud(PlatformKind::Web, fake, configure)
        }

        pub(crate) fn with_cloud(
            platform_kind: PlatformKind,
            fake: Rc<Fake>,
            configure: impl FnOnce(DesktopCloud) -> DesktopCloud,
        ) -> Self {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let harness = Self {
                fake: fake.clone(),
                platform,
                app,
                handle,
                _window: window,
            };
            harness.shell(|view, cx| {
                let ports = Ports(fake);
                view.attach_cloud(
                    configure(DesktopCloud::new(
                        platform_kind,
                        origin(),
                        Box::new(ports.clone()),
                        Box::new(ports.clone()),
                        Box::new(ports),
                    )),
                    cx,
                );
            });
            harness.platform.run_until_parked();
            harness
        }

        pub(crate) fn release_session_check(&self) {
            let waker = {
                let mut held = self.fake.session_held.borrow_mut();
                held.0 = false;
                held.1.take()
            };
            waker.expect("held session check").wake();
            self.platform.run_until_parked();
        }

        pub(crate) fn shell<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app.update(|cx| {
                self.handle
                    .update(cx, |view, _, cx| f(view, cx))
                    .expect("desktop view")
            })
        }

        /// Let the held quota answer go and run until the read gives the runtime back.
        fn end_read(&self) {
            let waker = {
                let mut held = self.fake.quota_held.borrow_mut();
                held.0 = false;
                held.1.take()
            };
            waker.expect("held quota answer").wake();
            self.platform.run_until_parked();
            self.shell(|view, _| assert!(!view.cloud.background_read));
        }

        fn revoking(&self) -> Option<String> {
            self.shell(|view, _| {
                (view.cloud.account_security.get(&scope()))
                    .and_then(|state| state.revoking_session_id.clone())
            })
        }
    }

    #[test]
    fn account_session_end_during_the_read_drops_the_waiting_sign_out() {
        use RemoteError::{AccountDeleted, SessionExpired};
        // (case, error that the shell gets, error of the quota read, account access at the end)
        let cases = [
            (
                "expired session",
                Some(SessionExpired),
                None,
                AccountAccess::ReauthRequired,
            ),
            (
                "deleted account",
                Some(AccountDeleted),
                None,
                AccountAccess::Sealed,
            ),
            (
                "read gets expired session",
                None,
                Some(SessionExpired),
                AccountAccess::ReauthRequired,
            ),
            (
                "read gets deleted account",
                None,
                Some(AccountDeleted),
                AccountAccess::Sealed,
            ),
        ];
        for (case, remote, read, access) in cases {
            let harness = Harness::reading(read);
            harness.shell(|view, cx| {
                view.request_sign_out(scope(), cx);
                assert!(view.cloud_action_busy(), "{case}");
                if let Some(error) = remote {
                    view.cloud_remote_error(scope(), None, error, cx);
                    assert_eq!(view.cloud.deferred_sign_out, None, "{case}");
                    assert!(!view.cloud_action_busy(), "{case}");
                }
            });
            harness.end_read();
            harness.shell(|view, _| {
                assert_eq!(view.cloud.deferred_sign_out, None, "{case}");
                assert!(
                    !matches!(view.cloud.dialog, Some(CloudDialog::SignOut { .. })),
                    "{case}"
                );
                assert_eq!(view.cloud.access(&scope()), access, "{case}");
            });
            assert!(harness.fake.sign_outs.borrow().is_empty(), "{case}");
        }
    }

    #[test]
    fn sign_in_during_the_read_opens_now_and_starts_its_flow_after_the_read() {
        let harness = Harness::reading(None);
        let probes = harness.fake.probes.get();
        harness.shell(|view, cx| {
            view.open_cloud_sign_in(None, None, String::new(), cx);
            assert!(matches!(
                view.cloud.dialog,
                Some(CloudDialog::SignIn { .. })
            ));
        });
        assert_eq!(harness.fake.probes.get(), probes, "the read holds the port");
        harness.end_read();
        harness.shell(|view, _| {
            let cloud = view.cloud_runtime.as_ref().expect("cloud runtime");
            assert!(cloud.sign_in_step().is_some(), "the sign-in flow starts");
            assert!(matches!(
                view.cloud.dialog,
                Some(CloudDialog::SignIn { .. })
            ));
            assert_eq!(view.cloud.error, None);
        });
        assert_eq!(harness.fake.probes.get(), probes + 1);
    }

    #[test]
    fn device_sign_out_during_the_read_waits_for_the_runtime() {
        // (case, error that the shell gets while the sign-out waits)
        let cases = [
            ("runtime back", None),
            ("expired session", Some(RemoteError::SessionExpired)),
            ("deleted account", Some(RemoteError::AccountDeleted)),
        ];
        for (case, remote) in cases {
            let harness = Harness::reading(None);
            harness.shell(|view, cx| {
                view.revoke_account_session(scope(), "sess-2".into(), cx);
                let state = &view.cloud.account_security[&scope()];
                assert_eq!(state.sessions_error, None, "{case}");
                assert!(
                    matches!(
                        &view.cloud.deferred_sign_out,
                        Some((_, DeferredAccountAction::RevokeSession { session_id, .. }))
                            if session_id == "sess-2"
                    ),
                    "{case}"
                );
            });
            assert_eq!(harness.revoking().as_deref(), Some("sess-2"), "{case}");
            if let Some(error) = remote.clone() {
                harness.shell(|view, cx| view.cloud_remote_error(scope(), None, error, cx));
                assert_eq!(harness.revoking(), None, "{case}");
            }
            harness.end_read();
            harness.shell(|view, _| assert_eq!(view.cloud.deferred_sign_out, None, "{case}"));
            assert_eq!(harness.revoking(), None, "{case}");
            let expected: &[&str] = if remote.is_none() { &["sess-2"] } else { &[] };
            assert_eq!(*harness.fake.sign_outs.borrow(), expected, "{case}");
            if remote.is_none() {
                harness.shell(|view, _| {
                    let sessions = &view.cloud.account_security[&scope()].sessions;
                    assert_eq!(sessions, &[session("sess-1")], "{case}");
                });
            }
        }
    }

    #[test]
    fn revoke_all_during_background_read_defers_and_preserves_login_on_transient_failure() {
        let harness = Harness::reading(None);
        *harness.fake.revoke_all_error.borrow_mut() = Some(RemoteError::TransientNetwork);
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.request_revoke_all_sessions(scope(), epoch, cx);
            assert!(view.cloud.account_security[&scope()].revoking_all);
            assert!(matches!(
                &view.cloud.deferred_sign_out,
                Some((_, DeferredAccountAction::RevokeAllSessions { .. }))
            ));
        });
        harness.end_read();
        assert_eq!(harness.fake.revoke_all_calls.get(), 1);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            let sec = &view.cloud.account_security[&scope()];
            assert!(!sec.revoking_all);
            assert!(sec.sessions_error.is_some());
        });

        // Retrying once server succeeds signs out locally.
        *harness.fake.revoke_all_error.borrow_mut() = None;
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.request_revoke_all_sessions(scope(), epoch, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.revoke_all_calls.get(), 2);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
            assert!(!view.cloud.account_security.contains_key(&scope()));
            assert!(view.cloud.web_sign_out_committed);
        });
    }

    #[test]
    fn revoke_all_session_expired_marks_reauth_and_keeps_vault_and_error() {
        let harness = Harness::reading(None);
        harness.end_read();
        *harness.fake.revoke_all_error.borrow_mut() = Some(RemoteError::SessionExpired);
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.request_revoke_all_sessions(scope(), epoch, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.revoke_all_calls.get(), 1);
        assert!(harness.fake.credentials.borrow().is_some());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
            assert!(!view.cloud.pending_local_cleanup.contains_key(&scope()));
            assert!(!view.cloud.web_sign_out_committed);
            let msg = view.cloud.error.as_deref().unwrap_or("");
            assert!(
                msg.contains("Other devices may still be signed in"),
                "{msg}"
            );
            assert_eq!(
                view.cloud.account_security[&scope()]
                    .sessions_error
                    .as_deref(),
                Some(msg)
            );
        });
    }

    #[test]
    fn revoke_current_device_preserves_login_on_remote_failure_and_retries() {
        let harness = Harness::reading(None);
        harness.end_read();
        *harness.fake.sign_out_error.borrow_mut() = Some(RemoteError::TransientNetwork);
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.revoke_account_session_for_epoch(scope(), "sess-1".into(), epoch, true, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(*harness.fake.sign_outs.borrow(), vec!["sess-1"]);
        assert!(harness.fake.credentials.borrow().is_some());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(
                view.cloud.account_security[&scope()]
                    .sessions_error
                    .is_some()
            );
            assert!(!view.cloud.web_sign_out_committed);
        });

        *harness.fake.sign_out_error.borrow_mut() = None;
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.revoke_account_session_for_epoch(scope(), "sess-1".into(), epoch, true, cx);
        });
        harness.platform.run_until_parked();
        assert!(harness.fake.credentials.borrow().is_none());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
            assert!(view.cloud.web_sign_out_committed);
        });
    }

    #[test]
    fn revoke_all_vault_cleanup_retry_surfaces_error_and_completes_without_extra_rpc() {
        let harness = Harness::reading(None);
        harness.end_read();
        harness.fake.fail_vault_remove.set(true);
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.request_revoke_all_sessions(scope(), epoch, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.revoke_all_calls.get(), 1);
        assert!(harness.fake.credentials.borrow().is_some());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
            assert!(view.cloud.pending_local_cleanup.contains_key(&scope()));
            assert!(view.cloud.error.is_some());
            assert!(
                view.cloud.account_security[&scope()]
                    .sessions_error
                    .is_some()
            );
        });

        // Retrying triggers retry_local_cleanup with 0 extra remote RPCs.
        harness.fake.fail_vault_remove.set(false);
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.request_revoke_all_sessions(scope(), epoch, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.revoke_all_calls.get(), 1);
        assert!(harness.fake.credentials.borrow().is_none());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
            assert!(!view.cloud.pending_local_cleanup.contains_key(&scope()));
        });
    }

    #[test]
    fn save_local_copy_detects_concurrent_ack_and_new_edit_with_same_pending_count() {
        let harness = Harness::reading(None);
        harness.end_read();
        *harness.fake.write_snapshot.borrow_mut() = crate::cloud::PendingWriteSnapshot {
            pending_count: 1,
            doc_revisions: vec![("ws-1:doc-1".into(), 1)],
            pending_blobs: Vec::new(),
            editor_fingerprint: 0,
        };
        // During SaveLocalCopy, 1 old update is acked and 1 new edit is queued:
        // pending_count remains 1 (delta 0), but doc_revisions advances monotonically 1 -> 2.
        *harness.fake.on_save_local_copy_snapshot.borrow_mut() =
            Some(crate::cloud::PendingWriteSnapshot {
                pending_count: 1,
                doc_revisions: vec![("ws-1:doc-1".into(), 2)],
                pending_blobs: Vec::new(),
                editor_fingerprint: 0,
            });
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.revoke_all_cloud_sessions(
                scope(),
                epoch,
                Some(affine_client::auth::SignOutChoice::SaveLocalCopyThenSignOut),
                cx,
            );
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.revoke_all_calls.get(), 0);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(!view.cloud.web_sign_out_committed);
            assert!(matches!(
                view.cloud.dialog,
                Some(CloudDialog::SignOut {
                    pending_count: 1,
                    mode: crate::cloud::DesktopSignOutMode::RevokeAllDevices,
                    ..
                })
            ));
        });
    }

    #[test]
    fn busy_revoke_all_does_not_deadlock_and_leave_dialog_defers_cancel() {
        let harness = Harness::reading(None);
        // Runtime is checked out: calling revoke_all_cloud_sessions must NOT lock revoking_all=true.
        harness.shell(|view, cx| {
            let epoch = view.cloud.session_epochs.get(&scope()).copied();
            view.revoke_all_cloud_sessions(scope(), epoch, None, cx);
            let sec = &view.cloud.account_security[&scope()];
            assert!(!sec.revoking_all);
            assert!(sec.sessions_error.is_some());
            // Closing a SignOut dialog while cloud_runtime is checked out queues pending cancel.
            view.cloud.dialog = Some(CloudDialog::SignOut {
                scope: scope(),
                pending_count: 1,
                choice: None,
                mode: crate::cloud::DesktopSignOutMode::RevokeAllDevices,
                session_epoch: epoch,
            });
            view.leave_cloud_dialog(cx);
            assert!(view.cloud.pending_cancel_sign_out.contains(&scope()));
        });
        harness.end_read();
        harness.shell(|view, _| {
            assert!(view.cloud.pending_cancel_sign_out.is_empty());
        });
    }

    pub(crate) fn cookie_record(user: &str, session_expired: bool) -> AccountCredentials {
        AccountCredentials {
            scope: AccountScope {
                origin: origin(),
                user_id: user.into(),
            },
            generation: 4,
            session_epoch: 7,
            session: session(""),
            credential: StoredCredential::Cookie,
            session_expired,
            pending_refresh: None,
        }
    }

    #[test]
    fn web_session_checks_during_the_start_share_one_request_and_heal_the_expired_record() {
        let harness = Harness::web(Some(cookie_record("lin", true)), Some("lin"), true);
        harness.shell(|view, cx| {
            assert!(view.cloud.busy && view.cloud_runtime.is_none());
            // The network and the page come back, and a replica answers 401, while the check of
            // the start is still out.
            view.web_cloud_online(cx);
            view.web_cloud_online(cx);
            view.cloud_remote_error(scope(), Some("ws".into()), RemoteError::SessionExpired, cx);
            // The 401 waits for the check instead of ending the session.
            assert!(view.cloud.retry_web_catalog && view.cloud.pending_errors.is_empty());
            assert_ne!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
        });
        harness.release_session_check();
        assert_eq!(harness.fake.session_checks.get(), 1);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(!view.cloud.retry_web_catalog && !view.cloud.busy);
            assert!(view.cloud.pending_errors.is_empty());
        });
        let record = harness.fake.credentials.borrow().clone().expect("record");
        assert!(!record.session_expired);
        assert_eq!((record.session_epoch, record.generation), (7, 5));
        assert_eq!(
            harness.fake.effects.borrow().as_slice(),
            [AuthEffect::ResumeSync {
                scope: scope(),
                access_token: None,
            }]
        );

        // A live session stays as it is: no write and no new sign-in. The answer resumes the
        // replicas that a 401 paused.
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 2);
        let record = harness.fake.credentials.borrow().clone().expect("record");
        assert_eq!((record.session_epoch, record.generation), (7, 5));
        assert_eq!(harness.fake.effects.borrow().len(), 2);
    }

    #[test]
    fn a_web_session_check_that_comes_during_an_expired_answer_sends_one_more_request_and_heals() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        assert_eq!(harness.fake.session_checks.get(), 1);
        harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
        harness.fake.session_held.borrow_mut().0 = true;
        (harness.fake.session_answers.borrow_mut())
            .extend([Err(RemoteError::SessionExpired), Ok("lin".into())]);
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 2);
        // Another tab signs in again while the request is out, and the request answers `401`.
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.release_session_check();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
            assert!(view.cloud.retry_web_catalog && !view.cloud.busy);
        });
        let reads = harness.fake.catalog_reads.get();
        // The next tick sends the check that came during the request. Its answer heals the
        // session, and the shell reads the catalog. No check waits after it.
        for _ in 0..2 {
            (harness.platform).advance_clock(std::time::Duration::from_millis(250));
            harness.platform.run_until_parked();
        }
        assert_eq!(harness.fake.session_checks.get(), 3);
        assert_eq!(harness.fake.catalog_reads.get(), reads + 1);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(!view.cloud.retry_web_catalog && !view.cloud.busy);
        });
        let record = harness.fake.credentials.borrow().clone().expect("record");
        assert!(!record.session_expired);
    }

    #[test]
    fn two_expired_answers_in_a_row_send_one_more_check_and_then_stop() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
        harness.fake.session_held.borrow_mut().0 = true;
        (harness.fake.session_answers.borrow_mut()).extend([
            Err(RemoteError::SessionExpired),
            Err(RemoteError::SessionExpired),
        ]);
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.release_session_check();
        // The check that came during the request goes once at the next tick. Its `401` asks for
        // no further check.
        for _ in 0..8 {
            (harness.platform).advance_clock(std::time::Duration::from_millis(250));
            harness.platform.run_until_parked();
        }
        assert_eq!(harness.fake.session_checks.get(), 3);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::ReauthRequired);
            assert!(!view.cloud.retry_web_catalog && !view.cloud.busy);
        });
    }

    #[test]
    fn a_cookie_switch_during_a_live_answer_checks_the_new_account_once_at_the_next_tick() {
        let (alice, bob) = (user("alice"), user("bob"));
        let harness = Harness::web(Some(cookie_record("alice", false)), Some("alice"), false);
        assert_eq!(harness.fake.session_checks.get(), 1);
        harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
        harness.fake.session_held.borrow_mut().0 = true;
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 2);
        // Another tab switches the cookie to bob while the check of alice is out, and the
        // network comes back. Then alice answers `200`.
        *harness.fake.cookie.borrow_mut() = Some(bob.clone());
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.release_session_check();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&alice), AccountAccess::Active);
            assert!(view.cloud.retry_web_catalog && !view.cloud.busy);
        });
        for _ in 0..8 {
            (harness.platform).advance_clock(std::time::Duration::from_millis(250));
            harness.platform.run_until_parked();
        }
        assert_eq!(harness.fake.session_checks.get(), 3);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&alice), AccountAccess::ReauthRequired);
            assert_eq!(view.cloud.access(&bob), AccountAccess::Active);
            assert_eq!(view.cloud.active_scope, Some(bob.clone()));
            assert!(!view.cloud.retry_web_catalog && !view.cloud.busy);
        });
        assert_eq!(resumed(&harness.fake, &bob), 1);
    }

    #[test]
    fn a_refused_replica_asks_the_session_endpoint_once_and_a_live_answer_restarts_it() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        harness.shell(|view, cx| view.start_web_cloud_clock(|| 0, cx));
        // A minute after the check of the start, the server refuses the replica connection.
        harness
            .platform
            .advance_clock(std::time::Duration::from_secs(61));
        harness.platform.run_until_parked();
        let resumes = resumed(&harness.fake, &scope());
        harness.fake.session_held.borrow_mut().0 = true;
        harness.fake.replica_refused.set(true);
        // Each tick reports the refusal again while the one check is out.
        for _ in 0..4 {
            (harness.platform).advance_clock(std::time::Duration::from_millis(250));
            harness.platform.run_until_parked();
        }
        assert_eq!(harness.fake.session_checks.get(), 2);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(view.cloud.busy);
        });
        harness.release_session_check();
        for _ in 0..4 {
            (harness.platform).advance_clock(std::time::Duration::from_millis(250));
            harness.platform.run_until_parked();
        }
        assert_eq!(harness.fake.session_checks.get(), 2);
        assert_eq!(resumed(&harness.fake, &scope()), resumes + 1);
        assert!(!harness.fake.replica_refused.get());
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
            assert!(!view.cloud.retry_web_catalog && !view.cloud.busy);
        });
    }

    #[test]
    fn a_sign_out_ends_the_account_for_every_answer_and_keeps_the_mark_unless_the_server_confirmed()
    {
        // (answer of the sign-out request, sign-out mark after it)
        for (answer, marked) in [
            (None, false),
            (Some(RemoteError::SessionExpired), true),
            (Some(RemoteError::TransientNetwork), true),
            (
                Some(RemoteError::RateLimited {
                    retry_after_ms: None,
                }),
                true,
            ),
            (Some(RemoteError::Protocol("500".into())), true),
        ] {
            let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
            *harness.fake.sign_out_error.borrow_mut() = answer.clone();
            harness.shell(|view, cx| view.sign_out_cloud(scope(), None, cx));
            harness.platform.run_until_parked();
            harness.shell(|view, _| {
                assert_eq!(
                    view.cloud.access(&scope()),
                    AccountAccess::SignedOut,
                    "{answer:?}"
                );
                assert!(view.cloud.dialog.is_none(), "{answer:?}");
            });
            assert_eq!(harness.fake.sign_outs.borrow().len(), 1, "{answer:?}");
            assert!(harness.fake.credentials.borrow().is_none(), "{answer:?}");
            assert_eq!(
                harness.fake.signed_out.borrow().contains(&scope()),
                marked,
                "{answer:?}"
            );
        }
    }

    #[test]
    fn refused_requests_within_a_minute_of_an_answer_share_one_check_at_its_end() {
        use AccountAccess::{Active, ReauthRequired, SignedOut};
        // (case, answer of the session endpoint, sign-out mark, requests, access after it)
        let cases = [
            ("live", None, false, 2, Active),
            (
                "offline",
                Some(Err(RemoteError::TransientNetwork)),
                false,
                2,
                Active,
            ),
            (
                "server error",
                Some(Err(RemoteError::Protocol("503".into()))),
                false,
                2,
                Active,
            ),
            (
                "rate limit",
                Some(Err(RemoteError::RateLimited {
                    retry_after_ms: None,
                })),
                false,
                2,
                Active,
            ),
            (
                "no user",
                Some(Err(RemoteError::SessionExpired)),
                false,
                2,
                ReauthRequired,
            ),
            (
                "another user",
                Some(Ok("bob".to_owned())),
                false,
                2,
                ReauthRequired,
            ),
            ("signed out", None, true, 1, SignedOut),
        ];
        for (case, answer, signed_out, requests, access) in cases {
            let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
            assert_eq!(harness.fake.session_checks.get(), 1, "{case}");
            let resumes = resumed(&harness.fake, &scope());
            // Replicas and other account requests are refused again and again in the minute.
            harness.shell(|view, cx| {
                for workspace in [Some("ws"), None, Some("ws"), None] {
                    let workspace = workspace.map(str::to_owned);
                    view.cloud_remote_error(scope(), workspace, RemoteError::SessionExpired, cx);
                }
            });
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), 1, "{case}");
            harness.shell(|view, _| assert_eq!(view.cloud.access(&scope()), Active, "{case}"));
            assert!(
                (harness.fake.effects.borrow().iter())
                    .all(|effect| !matches!(effect, AuthEffect::StopSync { .. })),
                "{case}"
            );
            harness.fake.session_answers.borrow_mut().extend(answer);
            if signed_out {
                harness.fake.signed_out.borrow_mut().insert(scope());
            }
            // One check goes at the end of the minute, and only its answer ends the session.
            (harness.platform).advance_clock(std::time::Duration::from_secs(60));
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
            harness.shell(|view, _| assert_eq!(view.cloud.access(&scope()), access, "{case}"));
            let resumed_now = resumed(&harness.fake, &scope());
            assert_eq!(resumed_now, resumes + usize::from(case == "live"), "{case}");
            // No further check waits.
            (harness.platform).advance_clock(std::time::Duration::from_secs(120));
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
        }
    }

    #[test]
    fn a_refused_profile_or_catalog_read_asks_the_session_endpoint_and_reads_again_after_a_minute()
    {
        use AccountAccess::{Active, ReauthRequired};
        // (case, refused profile reads, refused list reads, answers of the session endpoint,
        // requests at the start, access after the start)
        let cases = [
            ("no current user", 2, 0, Vec::new(), 2, Active),
            ("refused list", 0, 2, Vec::new(), 2, Active),
            (
                "offline check",
                2,
                0,
                vec![Ok("lin".to_owned()), Err(RemoteError::TransientNetwork)],
                2,
                Active,
            ),
            (
                "no user",
                1,
                0,
                vec![Ok("lin".to_owned()), Err(RemoteError::SessionExpired)],
                2,
                ReauthRequired,
            ),
        ];
        for (case, profiles, lists, answers, requests, access) in cases {
            let fake = Fake::default();
            *fake.credentials.borrow_mut() = Some(cookie_record("lin", false));
            *fake.cookie.borrow_mut() = Some(scope());
            (fake.profile_errors.borrow_mut())
                .extend((0..profiles).map(|_| RemoteError::SessionExpired));
            (fake.list_errors.borrow_mut()).extend((0..lists).map(|_| RemoteError::SessionExpired));
            fake.session_answers.borrow_mut().extend(answers);
            let harness = Harness::web_with(Rc::new(fake));
            assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
            harness.shell(|view, _| {
                assert_eq!(view.cloud.access(&scope()), access, "{case}");
                assert!(!view.cloud.loaded_catalogs.contains(&scope()), "{case}");
            });
            if access != Active {
                (harness.platform).advance_clock(std::time::Duration::from_secs(180));
                harness.platform.run_until_parked();
                assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
                continue;
            }
            assert!(
                (harness.fake.effects.borrow().iter())
                    .all(|effect| !matches!(effect, AuthEffect::StopSync { .. })),
                "{case}"
            );
            // The read goes again once a minute, with one check before it and one after a
            // refusal, until the server answers it.
            let mut checks = requests;
            for _ in 1..profiles.max(lists) {
                (harness.platform).advance_clock(std::time::Duration::from_secs(60));
                harness.platform.run_until_parked();
                checks += 2;
                assert_eq!(harness.fake.session_checks.get(), checks, "{case}");
                harness.shell(|view, _| assert_eq!(view.cloud.access(&scope()), Active, "{case}"));
            }
            (harness.platform).advance_clock(std::time::Duration::from_secs(60));
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), checks + 1, "{case}");
            harness.shell(|view, _| {
                assert_eq!(view.cloud.access(&scope()), Active, "{case}");
                assert!(view.cloud.loaded_catalogs.contains(&scope()), "{case}");
            });
            (harness.platform).advance_clock(std::time::Duration::from_secs(180));
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), checks + 1, "{case}");
        }
    }

    #[test]
    fn a_start_without_the_user_cookie_syncs_only_after_the_session_endpoint_names_the_account() {
        use AccountAccess::{Active, ReauthRequired};
        let (lin, bob) = (scope(), user("bob"));
        // (case, answers of the start: the probe without a user and the check of the account
        // that the server named, access of lin, requests and resumes of lin at the start)
        let cases = [
            ("same user", vec![Ok("lin".to_owned())], Active, 2, 1),
            (
                "another user",
                vec![Ok("bob".to_owned())],
                ReauthRequired,
                2,
                0,
            ),
            (
                "offline",
                vec![Err(RemoteError::TransientNetwork)],
                Active,
                1,
                0,
            ),
            (
                "server error",
                vec![Err(RemoteError::Protocol("503".into()))],
                Active,
                1,
                0,
            ),
        ];
        for (case, answers, access, requests, resumes) in cases {
            // A browser restart dropped `affine_user_id` and kept the HttpOnly session cookie.
            let fake = Fake::default();
            *fake.credentials.borrow_mut() = Some(cookie_record("lin", false));
            fake.session_answers.borrow_mut().extend(answers);
            let harness = Harness::web_with(Rc::new(fake));
            assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
            assert_eq!(resumed(&harness.fake, &lin), resumes, "{case}");
            harness.shell(|view, _| assert_eq!(view.cloud.access(&lin), access, "{case}"));
            if case == "another user" {
                // The session of the browser belongs to bob: bob signs in and syncs.
                assert_eq!(resumed(&harness.fake, &bob), 1, "{case}");
                harness.shell(|view, _| assert_eq!(view.cloud.access(&bob), Active, "{case}"));
            }
            if resumes == 1 || access != Active {
                continue;
            }
            // The server names lin again: after the return of the network, or a minute after a
            // start that got no answer.
            harness
                .fake
                .session_answers
                .borrow_mut()
                .push_back(Ok("lin".to_owned()));
            if case == "offline" {
                harness.shell(|view, cx| view.web_cloud_online(cx));
            } else {
                (harness.platform).advance_clock(std::time::Duration::from_secs(60));
            }
            harness.platform.run_until_parked();
            assert_eq!(harness.fake.session_checks.get(), requests + 2, "{case}");
            assert_eq!(resumed(&harness.fake, &lin), 1, "{case}");
        }

        // Two accounts restore in key order (xin, then yan), and the session of the browser
        // belongs to yan, which is not the first account: xin expires, and yan syncs.
        let (yan, xin) = (user("yan"), user("xin"));
        let fake = Fake::default();
        *fake.credentials.borrow_mut() = Some(cookie_record("yan", false));
        *fake.second.borrow_mut() = Some(cookie_record("xin", false));
        fake.session_answers
            .borrow_mut()
            .push_back(Ok("yan".to_owned()));
        let harness = Harness::web_with(Rc::new(fake));
        assert_eq!(harness.fake.session_checks.get(), 2);
        assert_eq!(
            (resumed(&harness.fake, &xin), resumed(&harness.fake, &yan)),
            (0, 1)
        );
        harness.shell(|view, _| {
            let runtime = view.cloud_runtime.as_ref().expect("cloud runtime");
            assert_eq!(
                runtime.coordinator.visible_accounts(),
                [xin.clone(), yan.clone()]
            );
            assert_eq!(view.cloud.access(&xin), ReauthRequired);
            assert_eq!(view.cloud.access(&yan), Active);
        });
    }

    #[test]
    fn a_page_without_an_account_or_the_user_cookie_asks_the_session_endpoint_of_its_origin() {
        use AccountAccess::{Active, SignedOut};
        // (case, answer to the probe without a user, sign-out mark, requests, access of lin)
        let cases = [
            ("live session", Ok("lin".to_owned()), false, 2, Active),
            (
                "no session",
                Err(RemoteError::SessionExpired),
                false,
                1,
                SignedOut,
            ),
            ("signed out", Ok("lin".to_owned()), true, 1, SignedOut),
            (
                "offline",
                Err(RemoteError::TransientNetwork),
                false,
                1,
                SignedOut,
            ),
        ];
        for (case, answer, signed_out, requests, access) in cases {
            let fake = Fake::default();
            fake.session_answers.borrow_mut().push_back(answer);
            if signed_out {
                fake.signed_out.borrow_mut().insert(scope());
            }
            let harness = Harness::web_with(Rc::new(fake));
            assert_eq!(harness.fake.session_checks.get(), requests, "{case}");
            harness.shell(|view, _| assert_eq!(view.cloud.access(&scope()), access, "{case}"));
            assert_eq!(resumed(&harness.fake, &scope()), requests - 1, "{case}");
            assert_eq!(
                harness.fake.credentials.borrow().is_some(),
                access == Active,
                "{case}"
            );
        }
    }

    #[test]
    fn an_offline_sign_out_never_comes_back_through_the_cookie() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        *harness.fake.sign_out_error.borrow_mut() = Some(RemoteError::TransientNetwork);
        harness.shell(|view, cx| view.sign_out_cloud(scope(), None, cx));
        harness.platform.run_until_parked();
        let checks = harness.fake.session_checks.get();
        harness.shell(|view, cx| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
            view.web_cloud_online(cx);
        });
        harness.platform.run_until_parked();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
        });
        assert_eq!(harness.fake.session_checks.get(), checks);
        assert!(harness.fake.signed_out.borrow().contains(&scope()));

        // A cold start with the cookie still in the browser stays signed out.
        let fake = Fake::default();
        *fake.cookie.borrow_mut() = Some(scope());
        fake.signed_out.borrow_mut().insert(scope());
        let restarted = Harness::web_with(Rc::new(fake));
        restarted.shell(|view, cx| view.web_cloud_online(cx));
        restarted.platform.run_until_parked();
        assert_eq!(restarted.fake.session_checks.get(), 0);
        restarted.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
        });
    }

    pub(crate) fn user(id: &str) -> AccountScope {
        AccountScope {
            origin: origin(),
            user_id: id.into(),
        }
    }

    fn resumed(fake: &Fake, scope: &AccountScope) -> usize {
        let effects = fake.effects.borrow();
        let resume = |effect: &&AuthEffect| matches!(effect, AuthEffect::ResumeSync { scope: s, .. } if s == scope);
        effects.iter().filter(resume).count()
    }

    #[test]
    fn a_cookie_of_another_account_never_starts_the_old_account_and_shows_the_new_one() {
        let (alice, bob) = (user("alice"), user("bob"));
        // At the start the cookie already names bob: alice never syncs.
        let harness = Harness::web(Some(cookie_record("alice", false)), Some("bob"), false);
        assert_eq!(harness.fake.session_checks.get(), 1);
        assert_eq!(
            (resumed(&harness.fake, &alice), resumed(&harness.fake, &bob)),
            (0, 1)
        );
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&alice), AccountAccess::ReauthRequired);
            assert_eq!(view.cloud.access(&bob), AccountAccess::Active);
            assert_eq!(view.cloud.active_scope, Some(bob.clone()));
        });

        // Another tab switches the cookie to bob while alice syncs.
        let harness = Harness::web(Some(cookie_record("alice", false)), Some("alice"), false);
        harness.shell(|view, _| assert_eq!(view.cloud.active_scope, Some(alice.clone())));
        *harness.fake.cookie.borrow_mut() = Some(bob.clone());
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&alice), AccountAccess::ReauthRequired);
            assert_eq!(view.cloud.access(&bob), AccountAccess::Active);
            assert_eq!(view.cloud.active_scope, Some(bob.clone()));
        });
        let effects = harness.fake.effects.borrow().clone();
        let stop = effects.iter().position(
            |effect| matches!(effect, AuthEffect::StopSync { scope: s, .. } if *s == alice),
        );
        let resume = effects.iter().position(
            |effect| matches!(effect, AuthEffect::ResumeSync { scope: s, .. } if *s == bob),
        );
        assert!(stop.expect("stop of alice") < resume.expect("resume of bob"));
        // A late 401 of the old account never changes the new one.
        harness.shell(|view, cx| {
            view.cloud_remote_error(alice.clone(), None, RemoteError::SessionExpired, cx);
        });
        harness.platform.run_until_parked();
        harness.shell(|view, _| assert_eq!(view.cloud.access(&bob), AccountAccess::Active));
    }

    #[test]
    fn a_401_of_a_live_session_resumes_sync_and_a_repeat_waits_for_the_end_of_the_minute() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        let resumes = resumed(&harness.fake, &scope());
        // A minute after the check of the start, a refused replica asks the session endpoint.
        harness
            .platform
            .advance_clock(std::time::Duration::from_secs(61));
        harness.shell(|view, cx| {
            view.cloud_remote_error(scope(), Some("ws".into()), RemoteError::SessionExpired, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 2);
        assert_eq!(resumed(&harness.fake, &scope()), resumes + 1);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
        });
        // The replica is refused again right after: the session stays, and the check waits
        // for the end of the minute after the answer.
        harness.shell(|view, cx| {
            view.cloud_remote_error(scope(), Some("ws".into()), RemoteError::SessionExpired, cx);
        });
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 2);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
        });
        (harness.platform).advance_clock(std::time::Duration::from_secs(60));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 3);
        assert_eq!(resumed(&harness.fake, &scope()), resumes + 2);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
        });
    }

    #[test]
    fn a_sign_out_in_another_tab_stops_this_tab_at_its_next_check() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        // The other tab signed out offline: the record is gone and the mark is set.
        *harness.fake.credentials.borrow_mut() = None;
        harness.fake.signed_out.borrow_mut().insert(scope());
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.session_checks.get(), 1);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::SignedOut);
        });
        assert!(harness.fake.effects.borrow().iter().any(|effect| {
            matches!(effect, AuthEffect::StopSync { scope: s, .. } if *s == scope())
        }));
    }

    #[test]
    fn a_late_answer_for_another_account_never_expires_a_new_sign_in_of_another_tab() {
        let harness = Harness::web(Some(cookie_record("lin", false)), Some("lin"), false);
        let stops = |fake: &Fake| {
            let effects = fake.effects.borrow();
            let stop = |effect: &&AuthEffect| matches!(effect, AuthEffect::StopSync { scope: s, .. } if *s == scope());
            effects.iter().filter(stop).count()
        };
        let before = stops(&harness.fake);
        // The check of lin is out when another tab signs lin in again, and then it answers for
        // the account that the cookie held when the request left.
        let fresh = AccountCredentials {
            generation: 1,
            session_epoch: 8,
            session: session("s-new"),
            ..cookie_record("lin", false)
        };
        *harness.fake.sign_in_during_check.borrow_mut() = Some(fresh.clone());
        (harness.fake.session_answers.borrow_mut()).push_back(Ok("bob".into()));
        harness.shell(|view, cx| view.web_cloud_online(cx));
        harness.platform.run_until_parked();
        assert_eq!(harness.fake.credentials.borrow().as_ref(), Some(&fresh));
        assert_eq!(stops(&harness.fake), before);
        harness.shell(|view, _| {
            assert_eq!(view.cloud.access(&scope()), AccountAccess::Active);
        });
    }
}

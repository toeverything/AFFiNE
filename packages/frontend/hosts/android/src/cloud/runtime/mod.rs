//! The cloud composition root of the Android host.
//!
//! `CloudRuntime` owns one worker thread. The thread holds the `AuthCoordinator`, the
//! `AndroidCredentialVault`, one `CompatV027Adapter` (the session, catalog, and blob ports of the
//! legacy server), the `SignInFlow` of the open sign-in sheet, and the document peers with
//! their sockets. Commands run one at a time, so the coordinator and the vault never see two
//! writes at once. Each command carries the host time; Rust reads no clock.
//!
//! The runtime reports to the shell with JSON events. An event names accounts and steps,
//! never a token, a password, or a callback payload.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak, mpsc},
    thread::JoinHandle,
};

use affine_client::{
    auth::{
        AccountAccess, AuthCoordinator, AuthEffect, AuthError, NATIVE_REFRESH_WINDOW_MS,
        NativeCredential, NativeRefresh, NativeRefreshQueue, SignInFlow, SignInStep, SignOutChoice,
        SignOutGuard, SignOutProgress, TokenStamp, VaultError, native_access_error,
    },
    remote::RemoteError,
};
use affine_compat_v027::{
    CompatV027Adapter,
    http::{HttpClient, NativeClient, NativePlatform},
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::{Value, json};

mod peers;
mod sign_in;

pub use peers::shell_cloud_binder;
pub(crate) use peers::{SharedPeer, WeakPeer};

use super::{
    callback::{AuthCallback, parse_auth_callback},
    collab::AndroidCloudMobileHost,
    collab_dispatch::{
        CloudDispatch, WorkerMsg, access_name, active_opaque_events, current_dispatch,
        current_epoch_ms, register_active_cloud, runtime_public_doc_reader, step_name,
    },
    events,
    host_calls::{HostCallKind, HostCalls},
    legacy::{LegacyImport, import_legacy_sessions},
    transport::{AndroidHttpTransport, PeerKey, WsBridge, WsFrame},
    vault::AndroidCredentialVault,
};

/// A sign-in sheet action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignInAction {
    Email(String),
    EmailWithCaptcha(String),
    Password(String),
    Code(String),
    Captcha(String),
    RequestCode,
    RequestMagicLink,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloudCommand {
    /// Import `0.27.5` sessions once, then load every stored account.
    Restore,
    StartOAuth {
        origin: CanonicalOrigin,
        provider: String,
    },
    SignIn {
        origin: CanonicalOrigin,
        action: SignInAction,
    },
    /// An `affine://authentication` callback from a URL open or an authentication session.
    OpenUrl(String),
    /// A request with the current credential answered `401`.
    Refresh(AccountScope),
    ConnectWorkspace {
        scope: AccountScope,
        workspace_id: String,
    },
    DisconnectWorkspace {
        scope: AccountScope,
        workspace_id: String,
    },
    /// Advance the timers of every connected workspace: heartbeats, timeouts, and the reconnect
    /// backoff. The host sends it about once a second while a `syncPeers` event reports a
    /// nonzero count.
    Tick,
    /// The person asked to sign out. `pending_unsynced` counts the unsynced updates and blobs
    /// of every workspace of the account.
    SignOut {
        scope: AccountScope,
        pending_unsynced: usize,
        choice: Option<SignOutChoice>,
    },
    /// The host stored the local copy that a `saveLocalCopy` event asked for.
    CompleteLocalCopySignOut(AccountScope),
    Socket {
        connection: u64,
        frame: WsFrame,
    },
}

pub struct CloudConfig {
    pub installation_id: String,
    pub device_name: Option<String>,
    /// `Context.filesDir`, the parent of `datastore/auth-sessions.preferences_pb`.
    pub files_dir: std::path::PathBuf,
}

pub struct CloudRuntime {
    dispatch: Arc<CloudDispatch>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl CloudRuntime {
    pub fn start(config: CloudConfig) -> std::io::Result<Self> {
        let host = Arc::new(HostCalls::default());
        let (installation_id, device_name) = (
            config.installation_id.to_ascii_lowercase(),
            config.device_name.clone(),
        );
        let (sender, receiver) = mpsc::channel::<WorkerMsg>();
        let dispatch = Arc::new(CloudDispatch {
            host: host.clone(),
            commands: Mutex::new(Some(sender)),
            installation_id,
            device_name,
        });
        let worker_dispatch = Arc::downgrade(&dispatch);
        let worker = std::thread::Builder::new()
            .name("affine-cloud".into())
            .spawn(move || {
                let mut worker = Worker::new(host, config);
                worker.dispatch = worker_dispatch;
                while let Ok(msg) = receiver.recv() {
                    worker.handle_msg(msg);
                }
            })?;
        register_active_cloud(dispatch.clone());
        Ok(Self {
            dispatch,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn host(&self) -> &Arc<HostCalls> {
        &self.dispatch.host
    }

    /// Builds a [`affine_mobile::state::MobileCloudHost`] bound directly to this runtime.
    pub fn mobile_cloud_host(&self) -> Box<dyn affine_mobile::state::MobileCloudHost> {
        Box::new(AndroidCloudMobileHost::bound(self.dispatch.clone()))
    }

    /// Builds a [`affine_client::remote::ByteStreamPort`] bound directly to this runtime.
    pub fn byte_stream_port(&self) -> Box<dyn affine_client::remote::ByteStreamPort> {
        Box::new(AndroidCloudMobileHost::bound(self.dispatch.clone()))
    }

    /// Builds a strictly anonymous [`affine_client::remote::PublicDocReader`] over this runtime's
    /// HTTP transport.
    pub fn public_doc_reader(&self) -> Box<dyn affine_client::remote::PublicDocReader + Send> {
        runtime_public_doc_reader(self.dispatch.host.clone())
    }

    pub fn send(&self, command: CloudCommand, now_ms: i64) -> bool {
        self.dispatch.send_command(command, now_ms)
    }

    /// The current sign-in attempt. A host opens the page of an `authorize` or
    /// `appleAuthorize` event only while the `attempt` of the event is still this one.
    pub fn current_auth_attempt(&self) -> u64 {
        self.dispatch.host.auth_attempt()
    }

    /// Stop the worker. Calls that wait for the host fail, and the host thread leaves
    /// [`HostCalls::next`] once it took the remaining calls.
    pub fn close(&self) {
        self.dispatch.close();
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

impl Drop for CloudRuntime {
    fn drop(&mut self) {
        self.close();
    }
}

/// A random session epoch below 2^53, so that JSON readers keep it exact.
fn new_session_epoch() -> u64 {
    (uuid::Uuid::new_v4().as_u64_pair().0 % ((1 << 53) - 1)).max(1)
}

struct Worker {
    host: Arc<HostCalls>,
    dispatch: Weak<CloudDispatch>,
    vault: AndroidCredentialVault,
    adapter: CompatV027Adapter<AndroidHttpTransport>,
    probe: AndroidHttpTransport,
    auth: AuthCoordinator,
    refreshes: NativeRefreshQueue,
    clock: fn() -> i64,
    flow: Option<SignInFlow>,
    flow_attempt: Option<(CanonicalOrigin, u64)>,
    sockets: WsBridge,
    peers: BTreeMap<PeerKey, SharedPeer>,
    /// The account whose access token the adapter sends.
    bearer: Option<AccountScope>,
    now_ms: i64,
    /// The sign-in attempt that came with the running command.
    attempt: u64,
}

impl Drop for Worker {
    fn drop(&mut self) {
        for slot in self.peers.values() {
            peers::retire_opaque_link(slot);
        }
    }
}

impl Worker {
    fn new(host: Arc<HostCalls>, config: CloudConfig) -> Self {
        let client = HttpClient::Native(NativeClient {
            installation_id: config.installation_id.to_ascii_lowercase(),
            platform: NativePlatform::Android,
            device_name: config.device_name,
        });
        Self {
            vault: AndroidCredentialVault::new(host.clone(), &config.files_dir),
            adapter: CompatV027Adapter::new(AndroidHttpTransport::new(host.clone()), client, 0),
            probe: AndroidHttpTransport::new(host.clone()),
            auth: AuthCoordinator::new(),
            refreshes: NativeRefreshQueue::default(),
            clock: current_epoch_ms,
            flow: None,
            flow_attempt: None,
            sockets: WsBridge::new(host.clone()),
            peers: BTreeMap::new(),
            bearer: None,
            now_ms: 0,
            attempt: 0,
            host,
            dispatch: Weak::new(),
        }
    }

    fn emit(&self, event: Value) {
        self.host.post(HostCallKind::Event(event.to_string()));
    }

    fn emit_account(&self, scope: &AccountScope) {
        self.report_account(scope, false);
    }

    fn report_account(&self, scope: &AccountScope, restored: bool) {
        self.emit(json!({
            "type": "account",
            "origin": scope.origin.as_str(),
            "userId": scope.user_id,
            "access": access_name(self.auth.access(scope)),
            "restored": restored,
        }));
    }

    fn emit_step(&self) {
        self.emit_step_for(self.flow.as_ref().map(|flow| flow.origin().as_str()));
    }

    fn emit_step_for(&self, origin: Option<&str>) {
        let step = self.flow.as_ref().map(SignInFlow::step);
        let resend_delay_ms = match step {
            Some(
                SignInStep::EnteringCode { resend_at_ms, .. }
                | SignInStep::WaitingMagicLink { resend_at_ms, .. },
            ) => resend_at_ms.saturating_sub(self.now_ms).max(0),
            _ => 0,
        };
        let mut event = json!({
            "type": "signInStep",
            "step": step.map_or("idle", step_name),
            "attempt": self.attempt,
            "resendDelayMs": resend_delay_ms,
        });
        if let Some(origin) = origin {
            event["origin"] = json!(origin);
        }
        if let Some(SignInStep::SolvingCaptcha { gate, .. }) = step {
            event["captchaGate"] = json!(match gate {
                affine_client::auth::CaptchaGate::VerificationCode => "verification_code",
                affine_client::auth::CaptchaGate::MagicLink { .. } => "magic_link",
            });
        }
        self.emit(event);
    }

    fn emit_error(&self, command: &str, err: &AuthError, origin: Option<&str>) {
        let mut event = json!({
            "type": "error", "command": command, "message": err.to_string(),
            "attempt": self.attempt,
        });
        if let Some(origin) = origin.or_else(|| self.flow.as_ref().map(|f| f.origin().as_str())) {
            event["origin"] = json!(origin);
        }
        self.emit(event);
    }

    fn handle_msg(&mut self, msg: WorkerMsg) {
        match msg {
            WorkerMsg::Command(command, now_ms, attempt) => {
                self.attempt = attempt;
                futures::executor::block_on(self.run(command, now_ms));
            }
            WorkerMsg::AttachPeer { key, slot } => {
                self.now_ms = (self.clock)().max(self.now_ms);
                let token =
                    futures::executor::block_on(self.preflight(&key.scope, self.now_ms)).ok();
                self.now_ms = (self.clock)().max(self.now_ms);
                self.attach_peer(key, slot, self.now_ms, token, false);
            }
            WorkerMsg::ReleasePeer { key, slot } => self.release_peer(&key, &slot),
            WorkerMsg::PumpPeer {
                key,
                slot,
                connection,
            } => {
                self.now_ms = (self.clock)().max(self.now_ms);
                if self.pump_peer(&key, &slot, connection) {
                    futures::executor::block_on(self.refresh_peer(&key, self.now_ms));
                }
            }
            WorkerMsg::LookupToken {
                scope,
                expected_epoch,
                reply,
            } => {
                let now_ms = (self.clock)().max(self.now_ms);
                self.now_ms = now_ms;
                let token = if expected_epoch
                    .is_some_and(|epoch| Some(epoch) != self.auth.session_epoch(&scope))
                {
                    Err(RemoteError::TransientNetwork)
                } else {
                    futures::executor::block_on(self.preflight(&scope, now_ms))
                };
                let _ = reply.send(token);
            }
            WorkerMsg::RefreshRejected {
                scope,
                observed,
                reply,
            } => {
                let now_ms = (self.clock)().max(self.now_ms);
                self.now_ms = now_ms;
                let refreshed = futures::executor::block_on(self.renew(
                    &scope,
                    observed,
                    now_ms,
                    NativeRefresh::Rejected,
                ));
                let _ = reply.send(refreshed);
            }
            WorkerMsg::ReplayFinished {
                scope,
                stamp,
                rejected,
            } => {
                if self
                    .auth
                    .native_credential(&scope)
                    .is_some_and(|current| current.stamp == stamp)
                {
                    let now_ms = (self.clock)().max(self.now_ms);
                    self.refreshes
                        .replay_finished(&scope, stamp, now_ms, rejected);
                }
            }
            WorkerMsg::ConfirmedFailure {
                scope,
                epoch,
                error,
                reply,
            } => {
                let confirmed = self.auth.session_epoch(&scope) == Some(epoch)
                    && matches!(
                        (error, self.auth.access(&scope)),
                        (RemoteError::SessionExpired, AccountAccess::ReauthRequired)
                            | (RemoteError::AccountDeleted, AccountAccess::Sealed)
                    );
                let _ = reply.send(confirmed);
            }
        }
    }

    async fn run(&mut self, command: CloudCommand, now_ms: i64) {
        self.now_ms = now_ms;
        self.adapter.set_now_ms(now_ms);
        let name = match &command {
            CloudCommand::Restore => "restore",
            CloudCommand::StartOAuth { .. } => "startOAuth",
            CloudCommand::SignIn { .. } => "signIn",
            CloudCommand::OpenUrl(_) => "openUrl",
            CloudCommand::Refresh(_) => "refresh",
            CloudCommand::ConnectWorkspace { .. } => "connectWorkspace",
            CloudCommand::DisconnectWorkspace { .. } => "disconnectWorkspace",
            CloudCommand::Tick => "tick",
            CloudCommand::SignOut { .. } => "signOut",
            CloudCommand::CompleteLocalCopySignOut(_) => "completeLocalCopySignOut",
            CloudCommand::Socket { .. } => "socket",
        };
        let error_origin = match &command {
            CloudCommand::StartOAuth { origin, .. } | CloudCommand::SignIn { origin, .. } => {
                Some(origin.as_str().to_owned())
            }
            _ => None,
        };
        let result = match command {
            CloudCommand::Restore => self.restore().await,
            CloudCommand::StartOAuth { origin, provider } => {
                self.start_oauth(origin, &provider).await
            }
            CloudCommand::SignIn { origin, action } => self.sign_in(origin, action, now_ms).await,
            CloudCommand::OpenUrl(url) => self.open_url(&url).await,
            CloudCommand::Refresh(scope) => self.refresh(&scope).await,
            CloudCommand::ConnectWorkspace {
                scope,
                workspace_id,
            } => {
                let token = self.preflight(&scope, now_ms).await.ok();
                self.now_ms = (self.clock)().max(self.now_ms);
                self.connect_workspace(scope, workspace_id, self.now_ms, token);
                Ok(())
            }
            CloudCommand::DisconnectWorkspace {
                scope,
                workspace_id,
            } => {
                let key = PeerKey {
                    scope,
                    workspace_id,
                };
                if let Some(slot) = self.peers.remove(&key) {
                    peers::retire_opaque_link(&slot);
                    self.sockets.close(&key);
                    self.emit_peer_count();
                }
                Ok(())
            }
            CloudCommand::Tick => {
                for scope in self.auth.visible_accounts() {
                    let _ = self.preflight(&scope, now_ms).await;
                }
                let keys: Vec<PeerKey> = self.peers.keys().cloned().collect();
                for key in keys {
                    self.refresh_peer(&key, now_ms).await;
                    self.tick_peer(&key, now_ms);
                }
                Ok(())
            }
            CloudCommand::SignOut {
                scope,
                pending_unsynced,
                choice,
            } => {
                self.bind_account(&scope);
                let progress = self
                    .auth
                    .sign_out(
                        &mut self.vault,
                        &mut self.adapter,
                        &scope,
                        pending_unsynced,
                        choice,
                    )
                    .await;
                progress.map(|progress| self.report_sign_out(&scope, progress))
            }
            CloudCommand::CompleteLocalCopySignOut(scope) => {
                self.bind_account(&scope);
                let progress = self
                    .auth
                    .complete_local_copy_sign_out(&mut self.vault, &mut self.adapter, &scope)
                    .await;
                progress.map(|progress| self.report_sign_out(&scope, progress))
            }
            CloudCommand::Socket { connection, frame } => {
                let owner = self.sockets.owner(connection).cloned();
                self.socket(connection, &frame, now_ms);
                if let Some(key) = owner {
                    self.refresh_peer(&key, now_ms).await;
                }
                Ok(())
            }
        };
        if let Err(err) = result {
            self.emit_error(name, &err, error_origin.as_deref());
        }
    }

    /// Import the legacy sessions, then load every stored account. A legacy entry out of reach
    /// keeps the accounts of the vault: they load, and the error still reaches the host, which
    /// sends `Restore` again after the screen lock ends.
    async fn restore(&mut self) -> Result<(), AuthError> {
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
    fn report_sign_out(&mut self, scope: &AccountScope, progress: SignOutProgress) {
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

    fn apply(&mut self, effects: Vec<AuthEffect>) {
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
    fn bind_account(&mut self, scope: &AccountScope) {
        let token = self
            .auth
            .access_token(scope)
            .map(|token| (scope.clone(), token.to_owned()));
        self.bearer = token.as_ref().map(|(scope, _)| scope.clone());
        self.adapter.bind_bearer(token);
    }

    async fn refresh(&mut self, scope: &AccountScope) -> Result<(), AuthError> {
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

    async fn preflight(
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

    async fn renew(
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

#[cfg(test)]
mod tests {
    use affine_store::PeerSyncEvent;
    use serde_json::Value;

    use super::*;
    use affine_client::auth::{CredentialVault, StoredCredential};
    use affine_store::{DocAddress, DocRoute, WorkspaceResource};

    use crate::cloud::{
        host_calls::HostReply,
        vault::tests::{FakeKeystore, drive, record, temp_files_dir},
    };

    const NOW: i64 = 1_700_000_000_000;
    const SESSION: &str = "550e8400-e29b-41d4-a716-446655440000";
    const INSTALLATION: &str = "6F1C2C1E-0B7E-4D36-9D6A-2A1F3E4B5C6D";

    fn json_reply(value: Value) -> HostReply {
        HostReply {
            status: 200,
            headers: Vec::new(),
            body: value.to_string().into_bytes(),
        }
    }

    fn token_pair(access: &str) -> Value {
        json!({
            "tokenType": "Bearer",
            "accessToken": access,
            "refreshToken": format!("refresh-{access}"),
            "expiresIn": 300,
            "session": {"id": SESSION, "absoluteExpiresAt": "2025-01-01T00:00:00Z"}
        })
    }

    /// The scripted host: a Keystore double and a server that answers by path. It returns
    /// the events and the HTTP requests in order, until `until` accepts an event.
    struct ScriptedHost {
        keystore: FakeKeystore,
        requests: Vec<(String, Vec<(String, String)>, Value)>,
        /// The socket calls in order.
        sockets: Vec<HostCallKind>,
        refresh_status: i64,
    }

    impl ScriptedHost {
        fn http(
            &mut self,
            url: &str,
            headers: &[(String, String)],
            body: Option<&[u8]>,
        ) -> HostReply {
            let body: Value = body
                .and_then(|b| serde_json::from_slice(b).ok())
                .unwrap_or(Value::Null);
            self.requests.push((url.to_owned(), headers.to_vec(), body));
            let path = url
                .split_once("://")
                .and_then(|(_, suffix)| suffix.find('/').map(|start| &suffix[start..]))
                .unwrap_or(url);
            match path {
                "/api/oauth/preflight" => json_reply(json!({
                    "url": "https://accounts.example.com/auth?state=state-1"
                })),
                "/api/oauth/callback" => json_reply(json!({"id": "u1", "exchangeCode": "x"})),
                "/api/auth/session/exchange" => json_reply(token_pair("first")),
                "/api/auth/session/refresh" if self.refresh_status == 200 => {
                    json_reply(token_pair("second"))
                }
                "/api/auth/session/refresh" => HostReply {
                    status: self.refresh_status,
                    headers: Vec::new(),
                    body: br#"{"code":"REFRESH_TOKEN_REUSED"}"#.to_vec(),
                },
                "/api/auth/session" => json_reply(json!({"user": {"id": "u1"}})),
                path if path.starts_with("/api/auth/sessions/") => json_reply(json!({})),
                other => panic!("unexpected request {other}"),
            }
        }

        fn serve(&mut self, host: &HostCalls, mut until: impl FnMut(&Value) -> bool) -> Vec<Value> {
            let mut events = Vec::new();
            while let Some((id, kind)) = host.next() {
                let reply = match &kind {
                    HostCallKind::Event(text) => {
                        let event: Value = serde_json::from_str(text).expect("event JSON");
                        let done = until(&event);
                        events.push(event);
                        if done {
                            return events;
                        }
                        continue;
                    }
                    HostCallKind::Http {
                        url, headers, body, ..
                    } => self.http(url, headers, body.as_deref()),
                    HostCallKind::WsOpen { .. }
                    | HostCallKind::WsSendText { .. }
                    | HostCallKind::WsSendBinary { .. }
                    | HostCallKind::WsClose { .. } => {
                        self.sockets.push(kind);
                        continue;
                    }
                    _ => match self.keystore.answer(&kind) {
                        Some(reply) => reply,
                        None => continue,
                    },
                };
                host.complete(id, reply);
            }
            events
        }
    }

    fn kind(event: &Value) -> &str {
        event["type"].as_str().unwrap_or_default()
    }

    fn refresh_config() -> CloudConfig {
        CloudConfig {
            installation_id: INSTALLATION.into(),
            device_name: None,
            files_dir: temp_files_dir(std::thread::current().name().unwrap_or("native-refresh")),
        }
    }

    fn refresh_scope() -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "u1".into(),
        }
    }

    fn refresh_server() -> ScriptedHost {
        ScriptedHost {
            keystore: FakeKeystore::default(),
            requests: Vec::new(),
            sockets: Vec::new(),
            refresh_status: 200,
        }
    }

    impl ScriptedHost {
        fn answer(&mut self, call: &HostCallKind) -> Option<HostReply> {
            match call {
                HostCallKind::Http {
                    url, headers, body, ..
                } => Some(self.http(url, headers, body.as_deref())),
                _ => self.keystore.answer(call),
            }
        }

        fn refresh_requests(&self) -> Vec<&(String, Vec<(String, String)>, Value)> {
            self.requests
                .iter()
                .filter(|(url, _, _)| url.ends_with("/api/auth/session/refresh"))
                .collect()
        }
    }

    #[test]
    fn restore_and_foreground_tick_renew_due_tokens_before_new_connections() {
        let _guard = crate::cloud::active_cloud_test_guard();
        for (expiry, cold) in [(NOW, true), (NOW + 60_001, false)] {
            let host = Arc::new(HostCalls::default());
            let config = refresh_config();
            let files = config.files_dir.clone();
            let mut worker = Worker::new(host.clone(), config);
            worker.clock = || NOW;
            let mut server = refresh_server();
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://team.example.com").unwrap(),
                ..refresh_scope()
            };
            let mut stored = record(&scope, 1, 7);
            if let StoredCredential::Tokens {
                access_expires_at_ms,
                ..
            } = &mut stored.credential
            {
                *access_expires_at_ms = Some(expiry);
            }
            drive(&host, worker.vault.compare_and_swap(None, stored), |call| {
                server.answer(call)
            })
            .unwrap();
            let mut events = Vec::new();
            drive(&host, worker.run(CloudCommand::Restore, NOW), |call| {
                if let HostCallKind::Event(text) = call {
                    events.push(serde_json::from_str::<Value>(text).unwrap());
                }
                server.answer(call)
            });
            events.extend(posted(&host).0);
            assert!(events.iter().any(|event| {
                event["type"] == "account"
                    && event["restored"] == true
                    && event["origin"] == scope.origin.as_str()
                    && event["access"] == "active"
            }));
            assert_eq!(server.refresh_requests().len(), usize::from(cold));

            drive(&host, worker.run(CloudCommand::Tick, NOW + 1), |call| {
                server.answer(call)
            });
            let on_disk =
                drive(&host, worker.vault.load(&scope), |call| server.answer(call)).unwrap();
            assert_eq!(on_disk.session_epoch, 7);
            assert_eq!(on_disk.credential.access_token(), Some("second"));
            assert_eq!(server.refresh_requests().len(), 1);

            let key = PeerKey {
                scope,
                workspace_id: "ws".into(),
            };
            let link = active_opaque_events().link(&key.scope, &key.workspace_id);
            let slot = peers::new_slot_with_link(&key, link);
            worker.handle_msg(WorkerMsg::AttachPeer { key, slot });
            let (_, calls) = posted(&host);
            assert!(calls.iter().any(|call| matches!(call,
                HostCallKind::WsOpen { headers, .. }
                    if headers.iter().any(|(name, value)| name == "authorization" && value == "Bearer second")
            )));
            let _ = std::fs::remove_dir_all(files);
        }
    }

    #[test]
    fn cold_start_restores_self_hosted_profile_and_mounts_catalog_with_refreshed_bearer() {
        use crate::{editor_runtime::AndroidEditorRuntime, shell_workspace::ShellLaunch};
        use affine_legacy_import::{LegacyLocalStorageSnapshot, LegacyServerMetadata};
        use playground::FormFactor;

        let _guard = crate::cloud::active_cloud_test_guard();
        let config = refresh_config();
        let files = config.files_dir.clone();
        let origin = "https://team.example.com";
        let scope = AccountScope {
            origin: CanonicalOrigin::parse(origin).unwrap(),
            ..refresh_scope()
        };
        let launch = ShellLaunch::new("en", NOW, 0, false);
        let create_shell = || {
            AndroidEditorRuntime::new_shell(390.0, 844.0, 1.0, FormFactor::Phone, &launch).unwrap()
        };
        let mut previous = create_shell();
        assert!(!previous.mount_shell_workspaces(&files, &[], NOW));
        previous.restore_legacy_servers(&LegacyLocalStorageSnapshot {
            server_list: vec![LegacyServerMetadata {
                id: "srv-17".into(),
                base_url: origin.into(),
            }],
            ..Default::default()
        });
        drop(previous);
        let workspace_dir = files.join("workspaces");
        std::fs::create_dir_all(&workspace_dir).unwrap();
        std::fs::write(
            workspace_dir.join("shell-active-workspace.json"),
            json!({"space_id": "ws-cloud", "account": [origin, "u1"]}).to_string(),
        )
        .unwrap();

        let host = Arc::new(HostCalls::default());
        let (send, commands) = mpsc::channel();
        let dispatch = Arc::new(CloudDispatch {
            host: host.clone(),
            commands: Mutex::new(Some(send)),
            installation_id: config.installation_id.clone(),
            device_name: None,
        });
        register_active_cloud(dispatch.clone());
        let runtime = CloudRuntime {
            dispatch,
            worker: Mutex::new(None),
        };
        let mut worker = Worker::new(host.clone(), config);
        worker.clock = || NOW;
        let mut server = refresh_server();
        let mut stored = record(&scope, 1, 7);
        if let StoredCredential::Tokens {
            access_expires_at_ms,
            ..
        } = &mut stored.credential
        {
            *access_expires_at_ms = Some(NOW);
        }
        drive(&host, worker.vault.compare_and_swap(None, stored), |call| {
            server.answer(call)
        })
        .unwrap();

        let mut shell = create_shell();
        assert!(!shell.mount_shell_workspaces(&files, &[], NOW));
        assert!(!workspace_dir.join("workspace").exists());
        let mut events = Vec::new();
        drive(&host, worker.run(CloudCommand::Restore, NOW), |call| {
            if let HostCallKind::Event(text) = call {
                events.push(serde_json::from_str::<Value>(text).unwrap());
            }
            server.answer(call)
        });
        events.extend(posted(&host).0);
        for event in events.iter().filter(|event| kind(event) == "account") {
            assert!(shell.apply_native_cloud_event(&event.to_string()));
        }

        let restored = shell.root.shell().unwrap();
        let response_for = |operation| match operation {
            "listWorkspaces" => json!({
                "data": {"workspaces": [{
                    "id": "ws-cloud", "role": "Owner",
                    "permissions": {"Workspace_CreateDoc": true}
                }]}
            }),
            "accountProfile" => json!({
                "data": {"currentUser": {
                    "id": "u1", "email": "lin@example.com", "name": "Lin"
                }}
            }),
            _ => unreachable!(),
        };
        let mut calls = Vec::new();
        for operation in ["listWorkspaces", "accountProfile"] {
            shell.render_frame();
            for msg in commands.try_iter() {
                worker.handle_msg(msg);
                shell.render_frame();
            }
            let (id, url, headers, body) = loop {
                let (id, call) = host.try_next().expect("the catalog request");
                match call {
                    HostCallKind::Http {
                        url, headers, body, ..
                    } => {
                        break (id, url, headers, body);
                    }
                    other => calls.push(other),
                }
            };
            assert_eq!(url, format!("{origin}/graphql"));
            assert!(
                headers
                    .iter()
                    .any(|(key, value)| { key == "authorization" && value == "Bearer second" })
            );
            let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
            assert_eq!(body["operationName"], operation);
            assert!(host.complete(id, json_reply(response_for(operation))));
        }
        shell.render_frame();
        for msg in commands.try_iter() {
            worker.handle_msg(msg);
        }
        calls.extend(posted(&host).1);
        assert!(calls.iter().any(|call| matches!(call,
            HostCallKind::WsOpen { url, headers, .. }
                if url.starts_with("wss://team.example.com/")
                    && headers.iter().any(|(key, value)| key == "authorization" && value == "Bearer second")
        )));
        assert!(workspace_dir.join("workspace/srv-17/ws-cloud.db").is_file());
        shell
            .app
            .update(|cx| {
                restored.read_with(cx, |shell, _| {
                    let account = &shell.state.cloud.accounts[&scope];
                    assert_eq!(account.server_id, "srv-17");
                    assert_eq!(account.display_name, "Lin");
                    assert_eq!(shell.state.settings.account_email, "lin@example.com");
                    assert_eq!(shell.state.active_workspace().summary.id, "ws-cloud");
                })
            })
            .unwrap();
        drop(shell);
        drop(runtime);
        std::fs::remove_dir_all(files).unwrap();
    }

    #[test]
    fn socket_auth_refusals_back_off_without_losing_pending_edits() {
        use affine_client::remote::{DocumentPeer, PushUpdate};
        use affine_store::{LocalSeq, PushIntent};

        let _guard = crate::cloud::active_cloud_test_guard();
        for refusal in [
            r#"44{"message":"authentication required"}"#,
            r#"44{"status":401,"message":"expired"}"#,
        ] {
            let host = Arc::new(HostCalls::default());
            let config = refresh_config();
            let files = config.files_dir.clone();
            let mut worker = Worker::new(host.clone(), config);
            worker.clock = || NOW + 5_000;
            let mut server = refresh_server();
            let scope = refresh_scope();
            let key = PeerKey {
                scope: scope.clone(),
                workspace_id: "ws".into(),
            };
            drive(
                &host,
                worker.vault.compare_and_swap(None, record(&scope, 1, 7)),
                |call| server.answer(call),
            )
            .unwrap();
            drive(&host, worker.run(CloudCommand::Restore, NOW), |call| {
                server.answer(call)
            });
            worker.connect_cached_workspace(scope.clone(), key.workspace_id.clone(), NOW);
            let slot = worker.peers[&key].clone();
            let (_, calls) = posted(&host);
            let connection = calls
                .iter()
                .find_map(|call| match call {
                    HostCallKind::WsOpen { connection, .. } => Some(*connection),
                    _ => None,
                })
                .unwrap();
            peers::test_peer(&mut peers::lock(&slot))
                .push(
                    PushUpdate {
                        address: DocAddress {
                            scope: scope.clone(),
                            route: DocRoute::Workspace {
                                id: "ws".into(),
                                resource: WorkspaceResource::Page("doc-1".into()),
                            },
                        },
                        seq: LocalSeq(1),
                        update_v1: vec![1, 0],
                        intent: PushIntent::Update,
                    },
                    NOW,
                )
                .unwrap();

            worker.socket(connection, &WsFrame::Opened, NOW);
            worker.socket(connection, &WsFrame::Text(HANDSHAKE.into()), NOW);
            posted(&host);
            server.refresh_status = 503;
            drive(
                &host,
                worker.run(
                    CloudCommand::Socket {
                        connection,
                        frame: WsFrame::Text(refusal.into()),
                    },
                    NOW + 1,
                ),
                |call| server.answer(call),
            );
            let (events, calls) = posted(&host);
            assert!(events.iter().all(|e| e["event"] != "authRequired"));
            assert!(
                calls
                    .iter()
                    .all(|call| !matches!(call, HostCallKind::WsOpen { .. }))
            );
            assert_eq!(worker.auth.access(&scope), AccountAccess::Active);
            assert_eq!(
                peers::test_peer(&mut peers::lock(&slot)).pending_pushes(),
                1
            );
            assert_eq!(server.refresh_requests().len(), 1);

            server.refresh_status = 200;
            for now in [NOW + 1_001, NOW + 5_999] {
                drive(&host, worker.run(CloudCommand::Tick, now), |call| {
                    server.answer(call)
                });
                assert_eq!(server.refresh_requests().len(), 1);
            }
            drive(&host, worker.run(CloudCommand::Tick, NOW + 6_000), |call| {
                server.answer(call)
            });
            let requests = server.refresh_requests();
            assert_eq!(requests.len(), 2);
            let attempt = |request: &(String, Vec<(String, String)>, Value)| {
                request
                    .1
                    .iter()
                    .find(|(name, _)| name == "x-affine-refresh-attempt")
                    .unwrap()
                    .1
                    .clone()
            };
            assert_eq!(attempt(requests[0]), attempt(requests[1]));
            assert_eq!(worker.auth.access(&scope), AccountAccess::Active);
            assert_eq!(
                peers::test_peer(&mut peers::lock(&slot)).pending_pushes(),
                1
            );
            let (_, calls) = posted(&host);
            assert!(calls.iter().any(|call| matches!(call, HostCallKind::WsOpen { connection: next, headers, .. }
                if *next != connection && headers.iter().any(|(name, value)| name == "authorization" && value == "Bearer second")
            )));
            let _ = std::fs::remove_dir_all(files);
        }
    }

    #[test]
    fn an_expired_token_during_preflight_defers_the_socket_and_keeps_the_peer() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let host = Arc::new(HostCalls::default());
        let config = refresh_config();
        let files = config.files_dir.clone();
        let mut worker = Worker::new(host.clone(), config);
        worker.clock = || NOW;
        let mut server = refresh_server();
        let scope = refresh_scope();
        let mut stored = record(&scope, 1, 7);
        if let StoredCredential::Tokens {
            access_expires_at_ms,
            ..
        } = &mut stored.credential
        {
            *access_expires_at_ms = Some(NOW + 5_000);
        }
        drive(&host, worker.vault.compare_and_swap(None, stored), |call| {
            server.answer(call)
        })
        .unwrap();
        drive(
            &host,
            worker.run(CloudCommand::Restore, NOW - 60_000),
            |call| server.answer(call),
        );
        worker.clock = || NOW + 6_000;
        server.refresh_status = 503;
        let key = PeerKey {
            scope: scope.clone(),
            workspace_id: "ws".into(),
        };
        let connect = || CloudCommand::ConnectWorkspace {
            scope: scope.clone(),
            workspace_id: "ws".into(),
        };
        drive(&host, worker.run(connect(), NOW), |call| {
            server.answer(call)
        });
        let (_, calls) = posted(&host);
        assert!(
            calls
                .iter()
                .all(|call| !matches!(call, HostCallKind::WsOpen { .. }))
        );
        let slot = worker.peers[&key].clone();

        server.refresh_status = 200;
        drive(&host, worker.run(CloudCommand::Tick, NOW + 7_000), |call| {
            server.answer(call)
        });
        let (_, calls) = posted(&host);
        let connection = calls
            .iter()
            .find_map(|call| match call {
                HostCallKind::WsOpen {
                    connection,
                    headers,
                    ..
                } if headers
                    .iter()
                    .any(|(name, value)| name == "authorization" && value == "Bearer second") =>
                {
                    Some(*connection)
                }
                _ => None,
            })
            .unwrap();
        assert!(Arc::ptr_eq(&worker.peers[&key], &slot));

        drive(&host, worker.run(connect(), NOW + 7_001), |call| {
            server.answer(call)
        });
        let (_, calls) = posted(&host);
        assert!(calls.contains(&HostCallKind::WsClose { connection }));
        assert_eq!(
            calls
                .iter()
                .filter(|call| matches!(call, HostCallKind::WsOpen { .. }))
                .count(),
            1
        );
        assert!(Arc::ptr_eq(&worker.peers[&key], &slot));
        let _ = std::fs::remove_dir_all(files);
    }

    #[test]
    fn dropping_the_mobile_runtime_cancels_refresh_before_the_host_replies() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let config = refresh_config();
        let files = config.files_dir.clone();
        let runtime = CloudRuntime::start(config).unwrap();
        let host = runtime.host().clone();
        let scope = refresh_scope();
        let mut server = refresh_server();
        let mut stored = record(&scope, 1, 7);
        if let StoredCredential::Tokens {
            access_expires_at_ms,
            ..
        } = &mut stored.credential
        {
            *access_expires_at_ms = Some(NOW);
        }
        let seed = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(seed.clone(), &files);
        drive(&seed, vault.compare_and_swap(None, stored), |call| {
            server.answer(call)
        })
        .unwrap();
        runtime.send(CloudCommand::Restore, NOW);
        let mut restored = false;
        let id = loop {
            let (id, call) = host.next().unwrap();
            if matches!(&call, HostCallKind::Http { url, .. } if url.ends_with("/api/auth/session/refresh"))
            {
                break id;
            }
            if let HostCallKind::Event(text) = &call {
                let event: Value = serde_json::from_str(text).unwrap();
                restored |= event["type"] == "account" && event["access"] == "active";
            }
            if let Some(reply) = server.answer(&call) {
                host.complete(id, reply);
            }
        };
        assert!(
            restored,
            "restore publishes the account before the held refresh"
        );
        drop(runtime);
        assert!(!host.complete(id, json_reply(token_pair("late"))));
        let _ = std::fs::remove_dir_all(files);
    }

    #[test]
    fn oauth_callback_signs_in_and_rust_owns_the_refresh() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let files = temp_files_dir("runtime");
        let runtime = CloudRuntime::start(CloudConfig {
            installation_id: INSTALLATION.into(),
            device_name: Some("Test Pixel".into()),
            files_dir: files.clone(),
        })
        .expect("runtime");
        let host = runtime.host().clone();
        let mut server = ScriptedHost {
            keystore: FakeKeystore::default(),
            requests: Vec::new(),
            sockets: Vec::new(),
            refresh_status: 200,
        };
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let scope = AccountScope {
            origin: origin.clone(),
            user_id: "u1".into(),
        };

        let callback = "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22state-1%22%2C%22provider%22%3A%22Google%22%7D";
        // A callback without a started sign-in goes nowhere.
        assert!(runtime.send(
            CloudCommand::OpenUrl("affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22state-1%22%7D".into()),
            NOW
        ));
        let events = server.serve(&host, |e| kind(e) == "error");
        assert_eq!(
            events.last().map(|e| e["command"].clone()),
            Some(json!("openUrl"))
        );

        runtime.send(
            CloudCommand::StartOAuth {
                origin: origin.clone(),
                provider: "Google".into(),
            },
            NOW,
        );
        let events = server.serve(&host, |e| kind(e) == "authorize");
        assert_eq!(
            events.last().map(|e| e["url"].clone()),
            Some(json!("https://accounts.example.com/auth?state=state-1"))
        );
        let forged = "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22other%22%7D";
        runtime.send(CloudCommand::OpenUrl(forged.into()), NOW);
        let events = server.serve(&host, |e| kind(e) == "error");
        assert_eq!(
            events.last().map(|e| e["command"].clone()),
            Some(json!("openUrl"))
        );

        runtime.send(CloudCommand::OpenUrl(callback.into()), NOW);
        let events = server.serve(&host, |e| kind(e) == "signInStep");
        assert!(
            events
                .iter()
                .any(|e| kind(e) == "account" && e["access"] == "active" && e["userId"] == "u1")
        );
        let exchange = server
            .requests
            .iter()
            .find(|(url, ..)| url.ends_with("/api/auth/session/exchange"))
            .expect("exchange request");
        assert_eq!(
            exchange.2["installationId"],
            INSTALLATION.to_ascii_lowercase()
        );
        assert_eq!(exchange.2["platform"], "android");
        for event in &events {
            let text = event.to_string();
            assert!(
                !text.contains("first") && !text.contains("refresh-"),
                "event leaks a token: {text}"
            );
        }

        // The refresh sends a persisted attempt ID and swaps in the new pair.
        runtime.send(CloudCommand::Refresh(scope.clone()), NOW + 1);
        server.serve(&host, |e| kind(e) == "account");
        let refresh = server
            .requests
            .iter()
            .rfind(|(url, ..)| url.ends_with("/api/auth/session/refresh"))
            .expect("refresh request");
        assert_eq!(refresh.2["refreshToken"], "refresh-first");
        let attempt = refresh
            .1
            .iter()
            .find(|(k, _)| k == "x-affine-refresh-attempt")
            .map(|(_, v)| v.clone())
            .expect("attempt header");
        assert!(affine_compat_v027::api_client::is_valid_lowercase_uuid(
            &attempt
        ));

        // A key out of reach keeps the account: the refresh reports it, never a sign-out.
        server.keystore.locked = true;
        runtime.send(CloudCommand::Refresh(scope.clone()), NOW + 2);
        let events = server.serve(&host, |e| kind(e) == "error");
        assert_eq!(
            events.last().map(|e| e["command"].clone()),
            Some(json!("refresh"))
        );
        server.keystore.locked = false;
        runtime.send(CloudCommand::Restore, NOW + 3);
        let events = server.serve(&host, |e| kind(e) == "account");
        assert_eq!(
            events.last().map(|e| e["access"].clone()),
            Some(json!("active"))
        );

        // A rejected refresh keeps the record and asks for a sign-in.
        server.refresh_status = 401;
        runtime.send(CloudCommand::Refresh(scope.clone()), NOW + 4);
        let events = server.serve(&host, |e| kind(e) == "account");
        assert_eq!(
            events.last().map(|e| e["access"].clone()),
            Some(json!("reauth_required"))
        );
        let events = server.serve(&host, |e| kind(e) == "error");
        assert_eq!(
            events.last().map(|e| e["command"].clone()),
            Some(json!("refresh"))
        );
        let store = crate::datastore::PreferencesDataStore::load_from_file(
            &crate::datastore::auth_datastore_path(&files),
        )
        .expect("datastore");
        assert!(
            store
                .keys()
                .any(|key| key.starts_with(crate::cloud::vault::VAULT_KEY_PREFIX)),
            "a rejected refresh keeps the record"
        );

        // A sign-out with unsynced changes asks first. Saving a local copy keeps the session
        // until the host reports the copy; then the vault keeps only a tombstone.
        let sign_out = |pending, choice| CloudCommand::SignOut {
            scope: scope.clone(),
            pending_unsynced: pending,
            choice,
        };
        let state = |events: &[Value]| events.last().map(|e| e["state"].clone());
        runtime.send(sign_out(2, None), NOW + 5);
        let events = server.serve(&host, |e| kind(e) == "signOut");
        assert_eq!(state(&events), Some(json!("blocked")));
        assert_eq!(
            events.last().map(|e| e["pendingCount"].clone()),
            Some(json!(2))
        );
        runtime.send(
            sign_out(2, Some(SignOutChoice::SaveLocalCopyThenSignOut)),
            NOW + 6,
        );
        let events = server.serve(&host, |e| kind(e) == "signOut");
        assert!(events.iter().any(|e| kind(e) == "saveLocalCopy"));
        assert_eq!(state(&events), Some(json!("savingLocalCopy")));
        runtime.send(
            CloudCommand::CompleteLocalCopySignOut(scope.clone()),
            NOW + 7,
        );
        let events = server.serve(&host, |e| kind(e) == "signOut");
        assert_eq!(state(&events), Some(json!("signedOut")));
        assert!(
            server
                .requests
                .iter()
                .any(|(url, ..)| url.ends_with(&format!("/api/auth/sessions/{SESSION}"))),
            "the sign-out ends the server session"
        );
        let store = crate::datastore::PreferencesDataStore::load_from_file(
            &crate::datastore::auth_datastore_path(&files),
        )
        .expect("datastore");
        let entry = store
            .get_string(&format!(
                "{}{}|u1",
                crate::cloud::vault::VAULT_KEY_PREFIX,
                origin.as_str()
            ))
            .expect("tombstone");
        assert!(entry.contains("\"sealed\":null"), "{entry}");

        // A new sign-in after the sign-out, then a sign-out without unsynced changes, which
        // ends at once.
        runtime.send(
            CloudCommand::StartOAuth {
                origin: origin.clone(),
                provider: "Google".into(),
            },
            NOW + 8,
        );
        let events = server.serve(&host, |e| kind(e) == "signInStep");
        assert!(events.iter().any(|e| kind(e) == "authorize"));
        runtime.send(CloudCommand::OpenUrl(callback.into()), NOW + 8);
        let events = server.serve(&host, |e| kind(e) == "signInStep");
        assert!(
            events
                .iter()
                .any(|e| kind(e) == "account" && e["access"] == "active")
        );
        runtime.send(sign_out(0, None), NOW + 9);
        let events = server.serve(&host, |e| kind(e) == "signOut");
        assert_eq!(state(&events), Some(json!("signedOut")));

        runtime.close();
        assert_eq!(host.next(), None);
        let _ = std::fs::remove_dir_all(&files);
    }

    const SESSION_A: &str = "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6a";
    const HANDSHAKE: &str =
        r#"0{"sid":"eio","upgrades":[],"pingInterval":25000,"pingTimeout":20000}"#;

    fn ws_opens(server: &ScriptedHost) -> Vec<(u64, String)> {
        server
            .sockets
            .iter()
            .filter_map(|kind| match kind {
                HostCallKind::WsOpen {
                    connection,
                    headers,
                    ..
                } => headers
                    .iter()
                    .find(|(k, _)| k == "authorization")
                    .map(|(_, v)| (*connection, v.clone())),
                _ => None,
            })
            .collect()
    }

    /// Wait until the runtime handled every command sent before this one.
    fn barrier(runtime: &CloudRuntime, server: &mut ScriptedHost, host: &HostCalls, now: i64) {
        runtime.send(CloudCommand::OpenUrl("affine://barrier".into()), now);
        server.serve(host, |e| kind(e) == "error" && e["command"] == "openUrl");
    }

    #[test]
    fn two_accounts_keep_their_sockets_peer_events_reconnects_and_sign_outs_apart() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let files = temp_files_dir("two-accounts");
        let keystore = FakeKeystore::default();
        let runtime = CloudRuntime::start(CloudConfig {
            installation_id: INSTALLATION.into(),
            device_name: None,
            files_dir: files.clone(),
        })
        .expect("runtime");
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let scope = |user: &str| AccountScope {
            origin: origin.clone(),
            user_id: user.into(),
        };
        let (a, b) = (scope("a"), scope("b"));
        let mut records = Vec::new();
        for (scope, epoch, session) in [(&a, 31, SESSION_A), (&b, 32, "session-b")] {
            let mut stored = record(scope, 1, epoch);
            stored.session.id = session.into();
            stored.credential = StoredCredential::Tokens {
                access_token: format!("token-{}", scope.user_id),
                refresh_token: format!("refresh-{}", scope.user_id),
                access_expires_at_ms: None,
            };
            records.push(stored);
        }
        let seed = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(seed.clone(), &files);
        for stored in records {
            drive(&seed, vault.compare_and_swap(None, stored), |k| {
                keystore.answer(k)
            })
            .expect("seed");
        }
        let mut server = ScriptedHost {
            keystore,
            requests: Vec::new(),
            sockets: Vec::new(),
            refresh_status: 200,
        };
        let host = runtime.host().clone();

        let mut accounts = 0;
        runtime.send(CloudCommand::Restore, NOW);
        server.serve(&host, |e| {
            accounts += usize::from(kind(e) == "account");
            accounts == 2
        });

        // Both accounts connect a workspace with the same ID: two sockets, two peers.
        for scope in [&a, &b] {
            runtime.send(
                CloudCommand::ConnectWorkspace {
                    scope: scope.clone(),
                    workspace_id: "shared".into(),
                },
                NOW,
            );
        }
        server.serve(&host, |e| kind(e) == "syncPeers" && e["count"] == 2);
        let opens = ws_opens(&server);
        let [(socket_a, ref bearer_a), (socket_b, ref bearer_b)] = opens[..] else {
            panic!("two sockets: {opens:?}");
        };
        assert_eq!(
            (bearer_a.as_str(), bearer_b.as_str()),
            ("Bearer token-a", "Bearer token-b")
        );
        for (socket, now) in [(socket_a, NOW + 1), (socket_b, NOW + 1)] {
            runtime.send(
                CloudCommand::Socket {
                    connection: socket,
                    frame: WsFrame::Opened,
                },
                now,
            );
            runtime.send(
                CloudCommand::Socket {
                    connection: socket,
                    frame: WsFrame::Text(HANDSHAKE.into()),
                },
                now,
            );
        }
        let mut synced = Vec::new();
        server.serve(&host, |e| {
            if kind(e) == "workspaceSync" {
                synced.push((
                    e["userId"].clone(),
                    e["workspaceId"].clone(),
                    e["origin"].clone(),
                ));
            }
            synced.len() == 4
        });
        assert!(
            synced
                .iter()
                .all(|(_, ws, o)| ws == "shared" && o == origin.as_str())
        );
        assert_eq!(synced.iter().filter(|(user, ..)| user == "a").count(), 2);

        // An invalidation for account B reaches the shell as a peer event of B.
        for text in [
            r#"40{"sid":"sio-b"}"#,
            r#"42["space:broadcast-doc-invalidation",{"spaceType":"workspace","spaceId":"shared","inventoryChanged":true}]"#,
        ] {
            runtime.send(
                CloudCommand::Socket {
                    connection: socket_b,
                    frame: WsFrame::Text(text.into()),
                },
                NOW + 2,
            );
        }
        let events = server.serve(&host, |e| {
            kind(e) == "peerEvent" && e["event"] == "invalidated"
        });
        let invalidated = events.last().expect("invalidated event");
        assert_eq!(
            (
                &invalidated["origin"],
                &invalidated["userId"],
                &invalidated["workspaceId"],
                &invalidated["inventoryChanged"]
            ),
            (
                &json!(origin.as_str()),
                &json!("b"),
                &json!("shared"),
                &json!(true)
            )
        );

        // A lost socket reconnects only when the backoff (1 s for the first attempt) ends.
        let lost_at = NOW + 100;
        runtime.send(
            CloudCommand::Socket {
                connection: socket_a,
                frame: WsFrame::Closed("network".into()),
            },
            lost_at,
        );
        runtime.send(CloudCommand::Tick, lost_at + 999);
        barrier(&runtime, &mut server, &host, lost_at + 999);
        assert_eq!(
            ws_opens(&server).len(),
            2,
            "no socket before the backoff ends"
        );
        runtime.send(CloudCommand::Tick, lost_at + 1_000);
        barrier(&runtime, &mut server, &host, lost_at + 1_000);
        let opens = ws_opens(&server);
        assert_eq!(
            opens.len(),
            3,
            "exactly one new socket when the backoff ends"
        );
        let (socket_a2, bearer) = opens[2].clone();
        assert_eq!(bearer, "Bearer token-a");

        // Closing the workspace of account A leaves the socket of account B.
        server.sockets.clear();
        runtime.send(
            CloudCommand::DisconnectWorkspace {
                scope: a.clone(),
                workspace_id: "shared".into(),
            },
            lost_at + 1_001,
        );
        server.serve(&host, |e| kind(e) == "syncPeers" && e["count"] == 1);
        assert_eq!(
            server.sockets,
            vec![HostCallKind::WsClose {
                connection: socket_a2
            }]
        );

        // The sign-out of account A sends the token of A, although B signed in last.
        runtime.send(
            CloudCommand::SignOut {
                scope: a.clone(),
                pending_unsynced: 0,
                choice: None,
            },
            lost_at + 2_000,
        );
        let events = server.serve(&host, |e| kind(e) == "signOut");
        assert_eq!(
            events.last().map(|e| e["state"].clone()),
            Some(json!("signedOut"))
        );
        let delete = server
            .requests
            .iter()
            .find(|(url, ..)| url.ends_with(&format!("/api/auth/sessions/{SESSION_A}")))
            .expect("the sign-out of A ends its server session");
        assert!(
            delete
                .1
                .iter()
                .any(|(k, v)| k == "authorization" && v == "Bearer token-a")
        );
        assert!(
            server.sockets.iter().all(|kind| !matches!(kind,
            HostCallKind::WsClose { connection } if *connection == socket_b)),
            "B keeps its socket"
        );

        runtime.close();
    }

    /// The events and the other calls that the worker posted since the last read.
    fn posted(host: &HostCalls) -> (Vec<Value>, Vec<HostCallKind>) {
        let (mut events, mut calls) = (Vec::new(), Vec::new());
        while let Some((_, call)) = host.try_next() {
            match call {
                HostCallKind::Event(text) => {
                    events.push(serde_json::from_str(&text).expect("event JSON"));
                }
                other => calls.push(other),
            }
        }
        (events, calls)
    }

    #[test]
    fn revoked_workspace_reconnects_only_after_access_returns() {
        let host = Arc::new(HostCalls::default());
        let keystore = FakeKeystore::default();
        let files = temp_files_dir("revocations");
        let mut worker = Worker::new(
            host.clone(),
            CloudConfig {
                installation_id: INSTALLATION.into(),
                device_name: None,
                files_dir: files.clone(),
            },
        );
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
            user_id: "a".into(),
        };
        drive(
            &host,
            worker.vault.compare_and_swap(None, record(&scope, 1, 7)),
            |call| keystore.answer(call),
        )
        .expect("seed");
        drive(&host, worker.run(CloudCommand::Restore, NOW), |call| {
            keystore.answer(call)
        });
        assert_eq!(worker.auth.access(&scope), AccountAccess::Active);
        worker.connect_cached_workspace(scope.clone(), "ws".into(), NOW);
        let (_, calls) = posted(&host);
        let connection = calls
            .iter()
            .find_map(|call| match call {
                HostCallKind::WsOpen { connection, .. } => Some(*connection),
                _ => None,
            })
            .expect("socket");
        let key = PeerKey {
            scope: scope.clone(),
            workspace_id: "ws".into(),
        };

        // A document of the workspace: the shell hears it, and the workspace stays connected.
        let page = DocAddress {
            scope: scope.clone(),
            route: DocRoute::Workspace {
                id: "ws".into(),
                resource: WorkspaceResource::Page("page-1".into()),
            },
        };
        let revoked = PeerSyncEvent::PermissionRevoked {
            address: Some(page),
        };
        assert!(worker.on_peer_event(&key, &revoked));
        let (events, calls) = posted(&host);
        assert!(worker.peers.contains_key(&key), "the peer stays");
        assert_eq!(calls, Vec::new(), "the socket stays");
        assert_eq!(
            events
                .iter()
                .map(|e| (e["type"].clone(), e["event"].clone(), e["docId"].clone()))
                .collect::<Vec<_>>(),
            vec![(
                json!("peerEvent"),
                json!("permissionRevoked"),
                json!("page-1")
            )]
        );
        assert_eq!(
            worker.auth.workspace_access(&scope, "ws"),
            AccountAccess::Active
        );

        // The whole workspace: it is sealed and closed, and the account stays active.
        let revoked = PeerSyncEvent::PermissionRevoked { address: None };
        assert!(!worker.on_peer_event(&key, &revoked));
        let (events, calls) = posted(&host);
        assert!(worker.peers.is_empty(), "the peer is gone");
        assert_eq!(calls, vec![HostCallKind::WsClose { connection }]);
        let access: Vec<_> = events
            .iter()
            .filter(|e| kind(e) == "accessChanged")
            .map(|e| (e["workspaceId"].clone(), e["access"].clone()))
            .collect();
        assert_eq!(access, vec![(json!("ws"), json!("sealed")); 2]);
        assert!(
            events
                .iter()
                .any(|e| kind(e) == "syncPeers" && e["count"] == 0)
        );
        assert_eq!(worker.auth.access(&scope), AccountAccess::Active);
        assert_eq!(
            worker.auth.workspace_access(&scope, "ws"),
            AccountAccess::Sealed
        );
        worker.connect_cached_workspace(scope.clone(), key.workspace_id.clone(), NOW);
        let (events, calls) = posted(&host);
        assert!(worker.peers.is_empty());
        assert!(calls.is_empty());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "accessChanged");
        assert_eq!(events[0]["workspaceId"], "ws");
        assert_eq!(events[0]["access"], "sealed");

        worker.connect_cached_workspace(scope.clone(), "other-ws".into(), NOW);
        let other = PeerKey {
            scope: scope.clone(),
            workspace_id: "other-ws".into(),
        };
        let (_, calls) = posted(&host);
        assert!(matches!(calls.as_slice(), [HostCallKind::WsOpen { .. }]));
        assert_eq!(worker.peers.len(), 1);
        assert!(worker.peers.contains_key(&other));

        let effects = worker.auth.restore_access(&scope, Some(&key.workspace_id));
        worker.apply(effects);
        worker.connect_cached_workspace(scope, key.workspace_id.clone(), NOW);
        let (_, calls) = posted(&host);
        assert!(matches!(calls.as_slice(), [HostCallKind::WsOpen { .. }]));
        assert_eq!(worker.peers.len(), 2);
        assert!(worker.peers.contains_key(&key));
        let _ = std::fs::remove_dir_all(&files);
    }

    /// Take the host calls up to the HTTP request to `path` and hold it without a reply. The
    /// events on the way go to `events`.
    fn hold(host: &HostCalls, path: &str, events: &mut Vec<Value>) -> u64 {
        loop {
            match host.next() {
                Some((id, HostCallKind::Http { url, .. })) if url.ends_with(path) => return id,
                Some((_, HostCallKind::Event(text))) => {
                    events.push(serde_json::from_str(&text).expect("event JSON"));
                }
                Some((_, call)) => panic!("unexpected call {call:?}"),
                None => panic!("the runtime closed before {path}"),
            }
        }
    }

    /// The sign-in pages that the events open: the URL of an `authorize` event, and
    /// `apple:<state>` for an `appleAuthorize` event.
    fn pages(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match kind(e) {
                "authorize" => e["url"].as_str().map(str::to_owned),
                "appleAuthorize" => {
                    Some(format!("apple:{}", e["state"].as_str().unwrap_or_default()))
                }
                _ => None,
            })
            .collect()
    }

    const OAUTH: &str = "/api/oauth/preflight";
    const EMAIL: &str = "/api/auth/preflight";
    const GOOGLE_URL: &str = "https://accounts.example.com/auth?state=google";
    const APPLE_URL: &str = "https://appleid.apple.com/auth?state=%7B%22state%22%3A%22apple%22%7D";

    fn password_methods() -> Value {
        json!({ "methods": {
            "password": { "available": true },
            "magicLink": { "available": false },
            "oauth": { "available": false, "providers": [] },
        } })
    }

    #[test]
    fn sign_in_step_replaced_during_its_preflight_opens_no_stale_page() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let start = |provider: &str| CloudCommand::StartOAuth {
            origin: origin.clone(),
            provider: provider.into(),
        };
        let sign_in = |action| CloudCommand::SignIn {
            origin: origin.clone(),
            action,
        };
        let email = || sign_in(SignInAction::Email("a@example.com".into()));
        let google = json!({ "url": GOOGLE_URL });
        let apple = json!({ "url": APPLE_URL });
        // (case, the held first step, its preflight and reply, the steps sent while it waits,
        // the later preflights and replies, the pages, the final step)
        let cases = [
            (
                "cancel",
                start("Google"),
                OAUTH,
                google.clone(),
                vec![sign_in(SignInAction::Cancel)],
                vec![],
                vec![],
                "idle",
            ),
            (
                "apple",
                start("Google"),
                OAUTH,
                google.clone(),
                vec![start("Apple")],
                vec![(OAUTH, apple)],
                vec![APPLE_URL],
                "waiting_oauth",
            ),
            (
                "email after oauth",
                start("Google"),
                OAUTH,
                google.clone(),
                vec![email()],
                vec![(EMAIL, password_methods())],
                vec![],
                "entering_password",
            ),
            (
                "oauth after email",
                email(),
                EMAIL,
                password_methods(),
                vec![start("Google")],
                vec![(OAUTH, google.clone())],
                vec![GOOGLE_URL],
                "waiting_oauth",
            ),
            // The Apple start waits in the queue behind the Google preflight, and the cancel
            // after it ends both: the Apple start sends no preflight.
            (
                "queued start",
                start("Google"),
                OAUTH,
                google.clone(),
                vec![start("Apple"), sign_in(SignInAction::Cancel)],
                vec![],
                vec![],
                "idle",
            ),
        ];
        let _guard = crate::cloud::active_cloud_test_guard();
        for (case, first, path, reply, replacements, later, expected, step) in cases {
            let files = temp_files_dir(&format!("replaced-{}", case.replace(' ', "-")));
            let runtime = CloudRuntime::start(CloudConfig {
                installation_id: INSTALLATION.into(),
                device_name: None,
                files_dir: files.clone(),
            })
            .expect("runtime");
            let host = runtime.host().clone();
            let mut server = ScriptedHost {
                keystore: Default::default(),
                requests: Vec::new(),
                sockets: Vec::new(),
                refresh_status: 200,
            };
            let mut events = Vec::new();
            runtime.send(first, NOW);
            let held = hold(&host, path, &mut events);
            for replacement in replacements {
                runtime.send(replacement, NOW);
            }
            host.complete(held, json_reply(reply));
            for (path, reply) in later {
                let id = hold(&host, path, &mut events);
                host.complete(id, json_reply(reply));
            }
            events.extend(server.serve(&host, |e| kind(e) == "signInStep"));
            assert_eq!(pages(&events), expected, "{case}");
            assert_eq!(
                events.last().map(|e| e["step"].clone()),
                Some(json!(step)),
                "{case}"
            );
            assert!(
                events.iter().all(|e| kind(e) != "error"),
                "{case}: {events:?}"
            );
            assert!(
                server.requests.is_empty(),
                "{case}: no other preflight goes out"
            );

            // The flow takes the next start at once.
            runtime.send(start("Google"), NOW + 1);
            let events = server.serve(&host, |e| kind(e) == "signInStep");
            assert_eq!(pages(&events).len(), 1, "{case}");
            assert_eq!(
                events.last().map(|e| e["step"].clone()),
                Some(json!("waiting_oauth"))
            );
            runtime.close();
            let _ = std::fs::remove_dir_all(&files);
        }
    }

    #[test]
    fn host_takes_no_authorize_queued_before_a_cancel_or_a_new_start() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        for replacement in ["cancel", "apple"] {
            let files = temp_files_dir(&format!("queued-{replacement}"));
            let mut worker = Worker::new(
                Arc::new(HostCalls::default()),
                CloudConfig {
                    installation_id: INSTALLATION.into(),
                    device_name: None,
                    files_dir: files.clone(),
                },
            );
            let host = worker.host.clone();
            let mut events = Vec::new();
            let mut run = |worker: &mut Worker, command| {
                // `CloudRuntime::send` starts a new attempt for each of these commands.
                worker.attempt = host.raise_auth_attempt();
                drive(&host, worker.run(command, NOW), |call| match call {
                    HostCallKind::Event(text) => {
                        events.push(serde_json::from_str::<Value>(text).expect("event JSON"));
                        None
                    }
                    HostCallKind::Http { body, .. } => {
                        let apple = body
                            .as_deref()
                            .is_some_and(|b| String::from_utf8_lossy(b).contains("Apple"));
                        Some(json_reply(
                            json!({ "url": if apple { APPLE_URL } else { GOOGLE_URL } }),
                        ))
                    }
                    _ => None,
                });
            };
            run(
                &mut worker,
                CloudCommand::StartOAuth {
                    origin: origin.clone(),
                    provider: "Google".into(),
                },
            );
            // The Google `authorize` event waits in the host queue when the next step comes.
            let next = if replacement == "cancel" {
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::Cancel,
                }
            } else {
                CloudCommand::StartOAuth {
                    origin: origin.clone(),
                    provider: "Apple".into(),
                }
            };
            run(&mut worker, next);
            events.extend(posted(&host).0);
            let expected: Vec<String> = if replacement == "cancel" {
                vec![]
            } else {
                vec![APPLE_URL.to_owned()]
            };
            assert_eq!(pages(&events), expected, "{replacement}: {events:?}");
            let steps: Vec<_> = events
                .iter()
                .filter(|e| kind(e) == "signInStep")
                .map(|e| e["step"].clone())
                .collect();
            let last = if replacement == "cancel" {
                "idle"
            } else {
                "waiting_oauth"
            };
            assert_eq!(
                steps,
                vec![json!("waiting_oauth"), json!(last)],
                "{replacement}"
            );
            let _ = std::fs::remove_dir_all(&files);
        }
    }

    fn code_methods() -> Value {
        json!({ "methods": {
            "password": { "available": false },
            "magicLink": { "available": true },
            "oauth": { "available": false, "providers": [] },
        } })
    }

    #[test]
    fn oauth_start_or_email_after_a_finished_preflight_starts_from_idle() {
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let google = || CloudCommand::StartOAuth {
            origin: origin.clone(),
            provider: "Google".into(),
        };
        let email = || CloudCommand::SignIn {
            origin: origin.clone(),
            action: SignInAction::Email("a@example.com".into()),
        };
        // (case, the two steps, the email preflight reply, the pages, the steps)
        let cases = [
            (
                "email after the Google page",
                [google(), email()],
                password_methods(),
                vec![],
                ["waiting_oauth", "entering_password"],
            ),
            (
                "oauth after the code",
                [email(), google()],
                code_methods(),
                vec![GOOGLE_URL],
                ["entering_code", "waiting_oauth"],
            ),
        ];
        for (case, commands, methods, expected, steps) in cases {
            let files = temp_files_dir(&format!("restart-{}", case.replace(' ', "-")));
            let mut worker = Worker::new(
                Arc::new(HostCalls::default()),
                CloudConfig {
                    installation_id: INSTALLATION.into(),
                    device_name: None,
                    files_dir: files.clone(),
                },
            );
            let host = worker.host.clone();
            let (mut events, mut requests) = (Vec::new(), Vec::new());
            for command in commands {
                // `CloudRuntime::send` starts a new attempt for each of these commands.
                worker.attempt = host.raise_auth_attempt();
                drive(&host, worker.run(command, NOW), |call| match call {
                    HostCallKind::Event(text) => {
                        events.push(serde_json::from_str::<Value>(text).expect("event JSON"));
                        None
                    }
                    HostCallKind::Http { url, .. } => {
                        let path = url.trim_start_matches("https://app.affine.pro");
                        requests.push(path.to_owned());
                        Some(json_reply(match path {
                            OAUTH => json!({ "url": GOOGLE_URL }),
                            EMAIL => methods.clone(),
                            _ => json!({ "email": "a@example.com" }),
                        }))
                    }
                    _ => None,
                });
            }
            events.extend(posted(&host).0);
            assert_eq!(pages(&events), expected, "{case}");
            let seen: Vec<_> = events
                .iter()
                .filter(|e| kind(e) == "signInStep")
                .map(|e| e["step"].clone())
                .collect();
            assert_eq!(seen, steps.map(|step| json!(step)), "{case}");
            assert!(
                events.iter().all(|e| kind(e) != "error"),
                "{case}: {events:?}"
            );
            assert_eq!(
                requests.iter().filter(|path| *path == EMAIL).count(),
                1,
                "{case}: {requests:?}"
            );
            let _ = std::fs::remove_dir_all(&files);
        }
    }

    #[test]
    fn android_authorize_emits_origin_and_cancel_preserves_attempt_and_captcha_gate() {
        let files = temp_files_dir("android-authorize-origin");
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let mut worker = Worker::new(
            Arc::new(HostCalls::default()),
            CloudConfig {
                installation_id: INSTALLATION.into(),
                device_name: None,
                files_dir: files.clone(),
            },
        );
        let host = worker.host.clone();
        let mut events = Vec::new();
        let start_attempt = host.raise_auth_attempt();
        worker.attempt = start_attempt;
        drive(
            &host,
            worker.run(
                CloudCommand::StartOAuth {
                    origin: origin.clone(),
                    provider: "Google".into(),
                },
                NOW,
            ),
            |call| match call {
                HostCallKind::Event(text) => {
                    events.push(serde_json::from_str::<Value>(text).expect("event JSON"));
                    None
                }
                HostCallKind::Http { .. } => Some(json_reply(json!({ "url": GOOGLE_URL }))),
                _ => None,
            },
        );
        events.extend(posted(&host).0);
        worker.attempt = host.raise_auth_attempt();
        drive(
            &host,
            worker.run(
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::Cancel,
                },
                NOW,
            ),
            |_| None,
        );
        events.extend(posted(&host).0);
        let authorize = events
            .iter()
            .find(|e| kind(e) == "authorize")
            .expect("authorize event");
        assert_eq!(authorize["origin"], json!(origin.as_str()));
        assert_eq!(authorize["attempt"], json!(start_attempt));
        let steps: Vec<_> = events.iter().filter(|e| kind(e) == "signInStep").collect();
        assert_eq!(steps.len(), 2, "{events:?}");
        assert_eq!(steps[0]["step"], json!("waiting_oauth"));
        assert_eq!(steps[0]["attempt"], json!(start_attempt));
        assert_eq!(steps[0]["origin"], json!(origin.as_str()));
        assert_eq!(steps[1]["step"], json!("idle"));
        assert_eq!(steps[1]["attempt"], json!(start_attempt));
        assert_eq!(steps[1]["origin"], json!(origin.as_str()));

        events.clear();
        worker.attempt = host.raise_auth_attempt();
        drive(
            &host,
            worker.run(
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::EmailWithCaptcha("a@example.com".into()),
                },
                NOW,
            ),
            |call| match call {
                HostCallKind::Http { .. } => Some(json_reply(code_methods())),
                _ => None,
            },
        );
        events.extend(posted(&host).0);
        let captcha_step = events
            .iter()
            .find(|e| kind(e) == "signInStep")
            .expect("captcha signInStep");
        assert_eq!(captcha_step["step"], json!("solving_captcha"));
        assert_eq!(captcha_step["captchaGate"], json!("verification_code"));
        assert_eq!(captcha_step["origin"], json!(origin.as_str()));

        // Multi-step password attempt updates flow_attempt so Cancel reports the latest attempt.
        events.clear();
        worker.attempt = host.raise_auth_attempt();
        drive(
            &host,
            worker.run(
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::Email("a@example.com".into()),
                },
                NOW,
            ),
            |call| match call {
                HostCallKind::Http { .. } => Some(json_reply(password_methods())),
                _ => None,
            },
        );
        let pw_attempt = host.raise_auth_attempt();
        worker.attempt = pw_attempt;
        drive(
            &host,
            worker.run(
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::Password("wrong-secret".into()),
                },
                NOW,
            ),
            |call| match call {
                HostCallKind::Http { .. } => Some(HostReply {
                    status: 401,
                    headers: Vec::new(),
                    body: br#"{"message":"bad password"}"#.to_vec(),
                }),
                _ => None,
            },
        );
        worker.attempt = host.raise_auth_attempt();
        drive(
            &host,
            worker.run(
                CloudCommand::SignIn {
                    origin: origin.clone(),
                    action: SignInAction::Cancel,
                },
                NOW,
            ),
            |_| None,
        );
        events.extend(posted(&host).0);
        let multi_idle = events
            .iter()
            .rfind(|e| kind(e) == "signInStep" && e["step"] == json!("idle"))
            .expect("multi-step cancel idle event");
        assert_eq!(multi_idle["attempt"], json!(pw_attempt));
        assert_eq!(multi_idle["origin"], json!(origin.as_str()));
        let _ = std::fs::remove_dir_all(&files);
    }

    const LEGACY_SESSION: &str = r#"{"version":1,"tokenType":"Bearer","accessToken":"live","accessExpiresAt":1700000300000,"refreshToken":"refresh-live","refreshExpiresAt":"2027-01-01T00:00:00.000Z","session":{"id":"sess","absoluteExpiresAt":"2027-05-01T00:00:00.000Z"}}"#;

    #[test]
    fn locked_legacy_entry_keeps_vault_accounts_and_imports_once_after_unlock() {
        use crate::datastore::{AUTH_TOKEN_KEY_PREFIX, auth_datastore_path, update_file_string};
        let cloud = "https://app.affine.pro";
        let self_hosted = AccountScope {
            origin: CanonicalOrigin::parse("https://self.example.com").expect("origin"),
            user_id: "a".into(),
        };
        for with_vault_account in [true, false] {
            let files = temp_files_dir(&format!("locked-restore-{with_vault_account}"));
            let host = Arc::new(HostCalls::default());
            let mut keystore = FakeKeystore::default();
            let mut worker = Worker::new(
                host.clone(),
                CloudConfig {
                    installation_id: INSTALLATION.into(),
                    device_name: None,
                    files_dir: files.clone(),
                },
            );
            if with_vault_account {
                drive(
                    &host,
                    worker
                        .vault
                        .compare_and_swap(None, record(&self_hosted, 1, 7)),
                    |call| keystore.answer(call),
                )
                .expect("seed");
            }
            let path = auth_datastore_path(&files);
            let key = format!(
                "{AUTH_TOKEN_KEY_PREFIX}{}",
                affine_compat_v027::auth::legacy_storage_endpoint_key(cloud)
            );
            let envelope = FakeKeystore::seal(cloud, LEGACY_SESSION.as_bytes());
            update_file_string(&path, &key, &envelope).expect("seed legacy");
            let before = std::fs::read(&path).expect("datastore");
            let probes = std::cell::Cell::new(0);
            let restore = |worker: &mut Worker, keystore: &FakeKeystore| {
                let mut events = Vec::new();
                drive(
                    &host,
                    worker.run(CloudCommand::Restore, NOW),
                    |call| match call {
                        HostCallKind::Event(text) => {
                            events.push(serde_json::from_str::<Value>(text).expect("event JSON"));
                            None
                        }
                        HostCallKind::Http { .. } => {
                            probes.set(probes.get() + 1);
                            Some(json_reply(json!({"user": {"id": "u1"}})))
                        }
                        call => keystore.answer(call),
                    },
                );
                // `drive` takes only the events posted before its last host call.
                events.extend(posted(&host).0);
                events
            };
            let accounts = |events: &[Value]| -> Vec<(String, String)> {
                let mut accounts: Vec<_> = events
                    .iter()
                    .filter(|e| kind(e) == "account")
                    .map(|e| {
                        (
                            format!(
                                "{}|{}",
                                e["origin"].as_str().unwrap_or_default(),
                                e["userId"].as_str().unwrap_or_default()
                            ),
                            e["access"].as_str().unwrap_or_default().to_owned(),
                        )
                    })
                    .collect();
                accounts.sort();
                accounts
            };
            let a = |access: &str| {
                (
                    format!("{}|a", self_hosted.origin.as_str()),
                    access.to_owned(),
                )
            };
            let u1 = (format!("{cloud}|u1"), "active".to_owned());

            // Locked: the vault account still reports its state, and the error reaches the host.
            keystore.locked = true;
            let events = restore(&mut worker, &keystore);
            let expected = if with_vault_account {
                vec![a("vault_locked")]
            } else {
                vec![]
            };
            assert_eq!(accounts(&events), expected, "{with_vault_account}");
            assert!(
                events
                    .iter()
                    .any(|e| kind(e) == "error" && e["command"] == "restore"),
                "{events:?}"
            );
            assert_eq!(probes.get(), 0);
            assert_eq!(std::fs::read(&path).expect("datastore"), before);

            // Without the lock: one import, and each account resumes once.
            keystore.locked = false;
            let events = restore(&mut worker, &keystore);
            let mut expected = vec![u1.clone()];
            if with_vault_account {
                expected.push(a("active"));
            }
            expected.sort();
            assert_eq!(accounts(&events), expected, "{with_vault_account}");
            assert!(events.iter().all(|e| kind(e) != "error"), "{events:?}");
            assert_eq!(probes.get(), 1);

            // A later launch imports nothing again and keeps the legacy entry.
            restore(&mut worker, &keystore);
            assert_eq!(probes.get(), 1);
            let store = worker.vault.datastore().expect("datastore");
            assert_eq!(store.get_string(&key), Some(envelope.as_str()));
            let _ = std::fs::remove_dir_all(&files);
        }
    }

    #[test]
    fn restore_reports_a_damaged_vault_entry_and_loads_the_other_accounts() {
        let files = temp_files_dir("damaged-restore");
        let host = Arc::new(HostCalls::default());
        let keystore = FakeKeystore::default();
        let mut worker = Worker::new(
            host.clone(),
            CloudConfig {
                installation_id: INSTALLATION.into(),
                device_name: None,
                files_dir: files.clone(),
            },
        );
        let healthy = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
            user_id: "healthy".into(),
        };
        drive(
            &host,
            worker.vault.compare_and_swap(None, record(&healthy, 1, 7)),
            |call| keystore.answer(call),
        )
        .expect("seed");
        let damaged = format!(
            "{}https://app.affine.pro|damaged",
            crate::cloud::vault::VAULT_KEY_PREFIX
        );
        crate::datastore::update_file_string(
            &crate::datastore::auth_datastore_path(&files),
            &damaged,
            "{not json",
        )
        .expect("seed damaged");
        let mut events = Vec::new();
        drive(
            &host,
            worker.run(CloudCommand::Restore, NOW),
            |call| match call {
                HostCallKind::Event(text) => {
                    events.push(serde_json::from_str::<Value>(text).expect("event JSON"));
                    None
                }
                call => keystore.answer(call),
            },
        );
        events.extend(posted(&host).0);
        assert_eq!(worker.auth.access(&healthy), AccountAccess::Active);
        let ready = events
            .iter()
            .position(|e| kind(e) == "accountRestore")
            .expect("restore completion event");
        assert_eq!(events[ready]["state"], "ready");
        assert!(events[..ready].iter().any(|e| {
            kind(e) == "account" && e["userId"] == healthy.user_id && e["access"] == "active"
        }));
        let reported: Vec<_> = events
            .iter()
            .filter(|e| kind(e) != "account")
            .cloned()
            .collect();
        assert_eq!(
            reported,
            vec![
                json!({ "type": "accountRestore", "state": "ready" }),
                json!({ "type": "vaultEntryUnreadable", "origin": "https://app.affine.pro", "userId": "damaged" }),
            ]
        );
        let store = worker.vault.datastore().expect("datastore");
        assert_eq!(store.get_string(&damaged), Some("{not json"));
        let _ = std::fs::remove_dir_all(&files);
    }

    #[test]
    fn shell_binder_wakes_in_both_directions_and_retires_its_opaque_events() {
        for close_runtime in [false, true] {
            exercise_shell_binder(close_runtime);
        }
    }

    fn exercise_shell_binder(close_runtime: bool) {
        use affine_client::remote::PushUpdate;
        use affine_mobile::host_sync_bridge::CloudTarget;
        use affine_store::{LocalSeq, PushIntent};
        use futures::FutureExt;

        let _guard = crate::cloud::active_cloud_test_guard();
        let files = temp_files_dir("shell-binder");
        let keystore = FakeKeystore::default();
        let runtime = CloudRuntime::start(CloudConfig {
            installation_id: INSTALLATION.into(),
            device_name: None,
            files_dir: files.clone(),
        })
        .expect("runtime");
        let origin = CanonicalOrigin::parse("https://app.affine.pro").expect("origin");
        let a = AccountScope {
            origin: origin.clone(),
            user_id: "a".into(),
        };
        let mut stored = record(&a, 1, 31);
        stored.session.id = SESSION_A.into();
        stored.credential = StoredCredential::Tokens {
            access_token: "token-a".into(),
            refresh_token: "refresh-a".into(),
            access_expires_at_ms: None,
        };
        let seed = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(seed.clone(), &files);
        drive(&seed, vault.compare_and_swap(None, stored), |k| {
            keystore.answer(k)
        })
        .expect("seed");
        let mut server = ScriptedHost {
            keystore,
            requests: Vec::new(),
            sockets: Vec::new(),
            refresh_status: 200,
        };
        let host = runtime.host().clone();
        runtime.send(CloudCommand::Restore, NOW);
        server.serve(&host, |e| kind(e) == "account");

        // The binder attaches the peer of the workspace session to the worker, which opens its
        // socket with the token of the account.
        let mut binder = shell_cloud_binder();
        let wake = affine_client::doc_sync::SyncWake::default();
        let mut binding = binder(&CloudTarget {
            scope: &a,
            space_id: "shared",
            server_id: "affine-cloud",
            wake: &wake,
        })
        .expect("binding");
        server.serve(&host, |e| kind(e) == "syncPeers" && e["count"] == 1);
        let opens = ws_opens(&server);
        let [(socket, ref bearer)] = opens[..] else {
            panic!("one socket: {opens:?}");
        };
        assert_eq!(bearer, "Bearer token-a");
        for frame in [
            WsFrame::Opened,
            WsFrame::Text(HANDSHAKE.into()),
            WsFrame::Text(r#"40{"sid":"sio-a"}"#.into()),
        ] {
            runtime.send(
                CloudCommand::Socket {
                    connection: socket,
                    frame,
                },
                NOW + 1,
            );
        }
        barrier(&runtime, &mut server, &host, NOW + 1);

        let join = server
            .sockets
            .iter()
            .find_map(|call| match call {
                HostCallKind::WsSendText { text, .. } => {
                    let (ack, payload) = text.strip_prefix("42")?.split_once('[')?;
                    payload.starts_with(r#""space:join-batch""#).then_some(ack)
                }
                _ => None,
            })
            .expect("join request");
        runtime.send(
            CloudCommand::Socket {
                connection: socket,
                frame: WsFrame::Text(format!(
                    r#"43{join}[{{"data":{{"success":true,"clientId":"peer","protocolVersion":1}}}}]"#,
                )),
            },
            NOW + 2,
        );
        barrier(&runtime, &mut server, &host, NOW + 2);
        assert!(binding.peer.drain_events().contains(&PeerSyncEvent::Ready));

        let hub = active_opaque_events();
        let mut in_flight = hub.emit(&a, "shared", "custom", json!(1));
        barrier(&runtime, &mut server, &host, NOW + 2);
        assert_eq!(
            server
                .sockets
                .iter()
                .filter(|call| matches!(call,
                    HostCallKind::WsSendText { connection, text }
                        if *connection == socket && text.ends_with(r#"["custom",1]"#)
                ))
                .count(),
            1,
        );

        let mut waiter = wake.waiter();
        for (kind_name, frame) in [
            (
                "invalidated",
                r#"42["space:broadcast-doc-invalidation",{"spaceType":"workspace","spaceId":"shared","inventoryChanged":true}]"#,
            ),
            (
                "remoteUpdate",
                r#"42["space:broadcast-doc-updates",{"spaceType":"workspace","spaceId":"shared","docId":"shared","updates":["AQID"],"timestamp":10001}]"#,
            ),
            (
                "awareness",
                r#"42["space:broadcast-awareness-update",{"spaceType":"workspace","spaceId":"shared","docId":"shared","awarenessUpdate":"AQID"}]"#,
            ),
        ] {
            runtime.send(
                CloudCommand::Socket {
                    connection: socket,
                    frame: WsFrame::Text(frame.into()),
                },
                NOW + 2,
            );
            // This event is emitted after the runtime queued and signaled the session event.
            runtime.send(CloudCommand::OpenUrl("affine://barrier".into()), NOW + 2);
            let events = server.serve(&host, |e| kind(e) == "error" && e["command"] == "openUrl");
            assert!(
                events
                    .iter()
                    .any(|e| kind(e) == "peerEvent" && e["event"] == kind_name),
                "{events:?}"
            );
            assert!(waiter.take(), "{kind_name} did not wake the shell");
            assert!(binding.peer.drain_events().iter().any(|event| matches!(
                (kind_name, event),
                ("invalidated", PeerSyncEvent::Invalidated { .. })
                    | ("remoteUpdate", PeerSyncEvent::Updated { .. })
                    | ("awareness", PeerSyncEvent::Awareness { .. })
            )));
        }

        // A push of the session lands in the peer that the worker drives.
        binding
            .peer
            .push(
                PushUpdate {
                    address: DocAddress {
                        scope: a.clone(),
                        route: DocRoute::Workspace {
                            id: "shared".into(),
                            resource: WorkspaceResource::Page("doc-1".into()),
                        },
                    },
                    seq: LocalSeq(1),
                    update_v1: vec![1, 0],
                    intent: PushIntent::Update,
                },
                NOW + 3,
            )
            .expect("push");
        runtime.send(
            CloudCommand::Socket {
                connection: socket,
                frame: WsFrame::Text("2".into()),
            },
            NOW + 4,
        );
        let events = server.serve(&host, |e| kind(e) == "workspaceSync");
        let synced = events.last().expect("workspaceSync");
        assert_eq!(
            synced["pendingPushes"],
            json!(binding.peer.pending_pushes())
        );
        assert!(binding.peer.pending_pushes() > 0, "{synced}");

        assert_eq!((&mut in_flight).now_or_never(), None);
        if close_runtime {
            runtime.close();
        } else {
            server.sockets.clear();
            let release = binding.release.take().expect("release");
            release();
            server.serve(&host, |e| kind(e) == "syncPeers" && e["count"] == 0);
            assert_eq!(
                server.sockets,
                vec![HostCallKind::WsClose { connection: socket }]
            );
        }
        assert_eq!(hub.ready_connection(&a, "shared"), None);
        assert_eq!(
            in_flight.now_or_never(),
            Some(Err(RemoteError::TransientNetwork))
        );
        assert_eq!(
            hub.emit(&a, "shared", "custom", json!(2)).now_or_never(),
            Some(Err(RemoteError::TransientNetwork))
        );
        drop(binding);
        runtime.close();
        std::fs::remove_dir_all(files).unwrap();
    }

    #[test]
    fn opaque_emits_wake_the_current_peer_and_retire_with_it() {
        use std::{
            pin::Pin,
            task::{Context, Wake, Waker},
        };

        use affine_client::remote::{DocumentPeer, OpaqueEmit, OpaqueEventHub, PeerInput};
        use futures::FutureExt;

        struct EmitOnWake {
            hub: OpaqueEventHub,
            key: PeerKey,
            emitted: Mutex<Option<OpaqueEmit>>,
        }

        impl Wake for EmitOnWake {
            fn wake(self: Arc<Self>) {
                let emit =
                    self.hub
                        .emit(&self.key.scope, &self.key.workspace_id, "custom", json!(4));
                *self.emitted.lock().unwrap() = Some(emit);
            }
        }

        struct CheckPeerUnlocked(SharedPeer);

        impl Wake for CheckPeerUnlocked {
            fn wake(self: Arc<Self>) {
                assert!(self.0.try_lock().is_ok());
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum End {
            Disconnect,
            Release,
            Replace,
        }

        fn ready_socket(worker: &mut Worker, now: i64) -> u64 {
            let calls = posted(&worker.host).1;
            let connections: Vec<_> = calls
                .iter()
                .filter_map(|call| match call {
                    HostCallKind::WsOpen { connection, .. } => Some(*connection),
                    _ => None,
                })
                .collect();
            let [connection] = connections[..] else {
                panic!("expected one open: {calls:?}");
            };
            for frame in [
                WsFrame::Opened,
                WsFrame::Text(HANDSHAKE.into()),
                WsFrame::Text(r#"40{"sid":"sio"}"#.into()),
            ] {
                worker.socket(connection, &frame, now);
            }
            let join = posted(&worker.host)
                .1
                .into_iter()
                .find_map(|call| {
                    let HostCallKind::WsSendText { text, .. } = call else {
                        return None;
                    };
                    let (ack, payload) = text.strip_prefix("42")?.split_once('[')?;
                    payload
                        .starts_with(r#""space:join-batch""#)
                        .then(|| ack.to_owned())
                })
                .expect("join frame");
            worker.socket(
                connection,
                &WsFrame::Text(format!(
                    r#"43{join}[{{"data":{{"success":true,"clientId":"peer","protocolVersion":1}}}}]"#,
                )),
                now,
            );
            posted(&worker.host);
            connection
        }

        fn custom_frames(host: &HostCalls) -> Vec<(u64, Value)> {
            posted(host)
                .1
                .into_iter()
                .filter_map(|call| {
                    let HostCallKind::WsSendText { connection, text } = call else {
                        return None;
                    };
                    let (_, payload) = text.strip_prefix("42")?.split_once('[')?;
                    let event: Value = serde_json::from_str(&format!("[{payload}")).unwrap();
                    (event[0] == "custom").then(|| (connection, event[1].clone()))
                })
                .collect()
        }

        let host = Arc::new(HostCalls::default());
        let (send, mailbox) = mpsc::channel();
        let dispatch = Arc::new(CloudDispatch {
            host: host.clone(),
            commands: Mutex::new(Some(send)),
            installation_id: INSTALLATION.into(),
            device_name: None,
        });
        let config = refresh_config();
        let files = config.files_dir.clone();
        let mut worker = Worker::new(host.clone(), config);
        worker.dispatch = Arc::downgrade(&dispatch);
        worker.clock = || NOW;
        let hub = OpaqueEventHub::new(affine_compat_v027::sync::is_reserved_event);
        let scope = refresh_scope();
        let key = PeerKey {
            scope: scope.clone(),
            workspace_id: "ws".into(),
        };
        let emit = |number| hub.emit(&scope, "ws", "custom", json!(number));
        let credential = crate::cloud::vault::tests::record_without_access_expiry(&scope, 1, 7);
        let mut server = refresh_server();
        drive(
            &host,
            worker.vault.compare_and_swap(None, credential),
            |call| server.answer(call),
        )
        .unwrap();
        drive(&host, worker.auth.restore(&mut worker.vault), |call| {
            server.answer(call)
        })
        .unwrap();
        let new_slot = || peers::new_slot_with_link(&key, hub.link(&scope, "ws"));
        let mut slot = new_slot();
        let token = worker.auth.native_credential(&scope);
        worker.attach_peer(key.clone(), slot.clone(), NOW, token.clone(), false);
        let mut socket = ready_socket(&mut worker, NOW);
        let first = hub.ready_connection(&scope, "ws").expect("ready");

        // With the sender gone, the first maintenance tick sends the queued event.
        let sender = dispatch.commands.lock().unwrap().take().unwrap();
        let _fallback = emit(0);
        assert!(custom_frames(&host).is_empty());
        assert!(mailbox.try_recv().is_err());
        let next_tick = NOW + 1_000;
        worker.handle_msg(WorkerMsg::Command(CloudCommand::Tick, next_tick, 0));
        assert_eq!(worker.now_ms - NOW, 1_000);
        assert_eq!(custom_frames(&host), vec![(socket, json!(0))]);
        for tick in 2..=4 {
            worker.handle_msg(WorkerMsg::Command(
                CloudCommand::Tick,
                NOW + tick * 1_000,
                0,
            ));
            assert!(mailbox.try_recv().is_err());
            assert!(custom_frames(&host).is_empty());
        }

        // Empty ticks still produce no wakes once the sender is available.
        *dispatch.commands.lock().unwrap() = Some(sender);
        for tick in 5..=7 {
            worker.handle_msg(WorkerMsg::Command(
                CloudCommand::Tick,
                NOW + tick * 1_000,
                0,
            ));
            assert!(mailbox.try_recv().is_err());
            assert!(custom_frames(&host).is_empty());
        }

        // The worker gets one wake for three emits and sends them at the same clock time.
        // The inbound subscriber emits again inside the pump, while it holds the peer lock.
        let sub = hub.subscribe(&scope, "ws", "notice").unwrap();
        let reentrant = Arc::new(EmitOnWake {
            hub: hub.clone(),
            key: key.clone(),
            emitted: Mutex::new(None),
        });
        let waker = Waker::from(reentrant.clone());
        assert!(sub.poll_next(&mut Context::from_waker(&waker)).is_pending());
        let now = worker.now_ms;
        peers::test_peer(&mut peers::lock(&slot))
            .on_input(PeerInput::Text(r#"42["notice",{}]"#), now)
            .unwrap();
        let _batch = [emit(1), emit(2), emit(3)];
        let wake = mailbox.try_recv().expect("one wake");
        assert!(mailbox.try_recv().is_err());
        worker.handle_msg(wake);
        assert_eq!(worker.now_ms - now, 0);
        assert_eq!(
            custom_frames(&host),
            vec![(socket, json!(1)), (socket, json!(2)), (socket, json!(3))]
        );
        assert!(reentrant.emitted.lock().unwrap().is_some());
        worker.handle_msg(mailbox.try_recv().expect("wake during pump"));
        assert_eq!(custom_frames(&host), vec![(socket, json!(4))]);
        assert!(mailbox.try_recv().is_err());

        for end in [End::Disconnect, End::Release, End::Replace] {
            let old_slot = slot.clone();
            let mut sent = emit(5);
            worker.handle_msg(mailbox.try_recv().expect("wake from old connection"));
            assert_eq!(custom_frames(&host), vec![(socket, json!(5))], "{end:?}");
            if !matches!(end, End::Disconnect) {
                let waker = Waker::from(Arc::new(CheckPeerUnlocked(old_slot.clone())));
                assert!(
                    Pin::new(&mut sent)
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
            }

            let queued = emit(6);
            let stale = mailbox.try_recv().expect("wake from old connection");
            let now = worker.now_ms;
            match end {
                End::Disconnect => {
                    worker.socket(socket, &WsFrame::Closed("lost".into()), now);
                    posted(&host);
                }
                End::Release => {
                    worker.release_peer(&key, &slot);
                    posted(&host);
                }
                End::Replace => {
                    slot = new_slot();
                    worker.attach_peer(key.clone(), slot.clone(), now, token.clone(), false);
                }
            }
            for pending in [sent, queued, emit(8)] {
                assert_eq!(
                    pending.now_or_never(),
                    Some(Err(RemoteError::TransientNetwork)),
                    "{end:?}",
                );
            }
            assert!(mailbox.try_recv().is_err());

            match end {
                End::Disconnect => {
                    worker.handle_msg(WorkerMsg::Command(CloudCommand::Tick, now + 1_000, 0));
                }
                End::Release => {
                    slot = new_slot();
                    worker.attach_peer(key.clone(), slot.clone(), now, token.clone(), false);
                }
                End::Replace => {}
            }
            let old_socket = socket;
            let now = worker.now_ms;
            socket = ready_socket(&mut worker, now);
            assert_ne!(socket, old_socket);
            if matches!(end, End::Disconnect) {
                assert_ne!(hub.ready_connection(&scope, "ws"), Some(first));
            }

            let _current = emit(7);
            let current = mailbox.try_recv().expect("wake from new connection");
            worker.handle_msg(stale);
            assert!(custom_frames(&host).is_empty());
            worker.handle_msg(current);
            assert_eq!(custom_frames(&host), vec![(socket, json!(7))]);
            assert!(mailbox.try_recv().is_err());
            drop(old_slot);
        }
        std::fs::remove_dir_all(files).unwrap();
    }

    #[test]
    fn opaque_link_guard_toggles_with_sync_fence_seal_and_resume() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let host = Arc::new(HostCalls::default());
        let mut worker = Worker::new(
            host,
            CloudConfig {
                installation_id: INSTALLATION.into(),
                device_name: Some("Test Android".into()),
                files_dir: temp_files_dir("opaque-guard"),
            },
        );
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "u-opaque".into(),
        };
        let key = PeerKey {
            scope: scope.clone(),
            workspace_id: "ws-opaque".into(),
        };
        let hub = active_opaque_events();
        let link = hub.link(&scope, &key.workspace_id);
        link.set_ready(7);
        let slot = peers::new_slot_with_link(&key, link);
        worker.peers.insert(key.clone(), slot);
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), Some(7));

        // StopSync disables the opaque link without closing it.
        worker.apply(vec![AuthEffect::StopSync {
            scope: scope.clone(),
            workspace_id: Some(key.workspace_id.clone()),
        }]);
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), None);

        // ResumeSync re-enables the opaque link for non-sealed workspaces.
        worker.apply(vec![AuthEffect::ResumeSync {
            scope: scope.clone(),
            access_token: Some("tok-1".into()),
        }]);
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), Some(7));

        // Seal disables the opaque link.
        worker.apply(vec![AuthEffect::Seal {
            scope: scope.clone(),
            workspace_id: Some(key.workspace_id.clone()),
        }]);
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), None);

        // Re-enable, then AuthRequired disables the opaque link.
        worker.apply(vec![AuthEffect::ResumeSync {
            scope: scope.clone(),
            access_token: Some("tok-2".into()),
        }]);
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), Some(7));
        worker.on_peer_event(&key, &PeerSyncEvent::AuthRequired { address: None });
        assert_eq!(hub.ready_connection(&scope, &key.workspace_id), None);
    }
}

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
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
};

use affine_client::{
    auth::{
        AccountAccess, AuthCoordinator, AuthEffect, AuthError, ConnectionAuth, RefreshOutcome,
        SignInFlow, SignInStep, SignOutChoice, SignOutGuard, SignOutProgress,
    },
    remote::{DocumentPeer, PeerInput, RemoteError, SessionGrant},
};
use affine_compat_v027::{
    CompatV027Adapter,
    http::{HttpClient, NativeClient, NativePlatform},
    peer::LegacyDocumentPeer,
};
use affine_store::{AccountScope, CanonicalOrigin, IdConverter, PeerSyncEvent, SpaceKind};
use serde_json::{Value, json};

use super::{
    callback::{AuthCallback, parse_auth_callback},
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
    Password(String),
    Code(String),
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
    host: Arc<HostCalls>,
    commands: Mutex<Option<mpsc::Sender<(CloudCommand, i64)>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl CloudRuntime {
    pub fn start(config: CloudConfig) -> std::io::Result<Self> {
        let host = Arc::new(HostCalls::default());
        let (sender, receiver) = mpsc::channel::<(CloudCommand, i64)>();
        let worker_host = host.clone();
        let worker = std::thread::Builder::new()
            .name("affine-cloud".into())
            .spawn(move || {
                let mut worker = Worker::new(worker_host, config);
                while let Ok((command, now_ms)) = receiver.recv() {
                    futures::executor::block_on(worker.run(command, now_ms));
                }
            })?;
        Ok(Self {
            host,
            commands: Mutex::new(Some(sender)),
            worker: Mutex::new(Some(worker)),
        })
    }

    pub fn host(&self) -> &Arc<HostCalls> {
        &self.host
    }

    pub fn send(&self, command: CloudCommand, now_ms: i64) -> bool {
        self.commands
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .is_some_and(|sender| sender.send((command, now_ms)).is_ok())
    }

    /// Stop the worker. Calls that wait for the host fail, and the host thread leaves
    /// [`HostCalls::next`] once it took the remaining calls.
    pub fn close(&self) {
        drop(
            self.commands
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take(),
        );
        self.host.close();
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

fn access_name(access: AccountAccess) -> &'static str {
    match access {
        AccountAccess::Active => "active",
        AccountAccess::ReauthRequired => "reauth_required",
        AccountAccess::VaultLocked => "vault_locked",
        AccountAccess::Sealed => "sealed",
        AccountAccess::SignedOut => "signed_out",
    }
}

fn step_name(step: &SignInStep) -> &'static str {
    match step {
        SignInStep::Idle => "idle",
        SignInStep::EnteringPassword { .. } => "entering_password",
        SignInStep::EnteringCode { .. } => "entering_code",
        SignInStep::WaitingMagicLink { .. } => "waiting_magic_link",
        SignInStep::WaitingOAuth { .. } => "waiting_oauth",
        SignInStep::SolvingCaptcha { .. } => "solving_captcha",
        SignInStep::Authenticated => "authenticated",
    }
}

struct Worker {
    host: Arc<HostCalls>,
    vault: AndroidCredentialVault,
    adapter: CompatV027Adapter<AndroidHttpTransport>,
    probe: AndroidHttpTransport,
    auth: AuthCoordinator,
    flow: Option<SignInFlow>,
    sockets: WsBridge,
    peers: BTreeMap<PeerKey, LegacyDocumentPeer>,
    /// The account whose access token the adapter sends.
    bearer: Option<AccountScope>,
    now_ms: i64,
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
            flow: None,
            sockets: WsBridge::new(host.clone()),
            peers: BTreeMap::new(),
            bearer: None,
            now_ms: 0,
            host,
        }
    }

    fn emit(&self, event: Value) {
        self.host.post(HostCallKind::Event(event.to_string()));
    }

    fn emit_account(&self, scope: &AccountScope) {
        self.emit(json!({
            "type": "account",
            "origin": scope.origin.as_str(),
            "userId": scope.user_id,
            "access": access_name(self.auth.access(scope)),
        }));
    }

    fn emit_step(&self) {
        let step = self
            .flow
            .as_ref()
            .map_or("idle", |flow| step_name(flow.step()));
        self.emit(json!({ "type": "signInStep", "step": step }));
    }

    fn emit_error(&self, command: &str, err: &AuthError) {
        self.emit(json!({ "type": "error", "command": command, "message": err.to_string() }));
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
                self.connect_workspace(scope, workspace_id, now_ms);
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
                if self.peers.remove(&key).is_some() {
                    self.sockets.close(&key);
                    self.emit_peer_count();
                }
                Ok(())
            }
            CloudCommand::Tick => {
                let keys: Vec<PeerKey> = self.peers.keys().cloned().collect();
                for key in keys {
                    if let Some(peer) = self.peers.get_mut(&key) {
                        let _ = self.sockets.tick(&key, peer, now_ms);
                        self.drain_peer(&key);
                    }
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
                self.socket(connection, &frame, now_ms);
                Ok(())
            }
        };
        if let Err(err) = result {
            self.emit_error(name, &err);
        }
    }

    async fn restore(&mut self) -> Result<(), AuthError> {
        let imports = import_legacy_sessions(&mut self.vault, &mut self.probe, new_session_epoch)
            .await
            .map_err(AuthError::Vault)?;
        for import in imports {
            if let LegacyImport::NeedsSignIn(origin) = import {
                self.emit(json!({ "type": "legacyNeedsSignIn", "origin": origin.as_str() }));
            }
        }
        let effects = self.auth.restore(&mut self.vault).await?;
        self.apply(effects);
        // `ResumeSync` already reported the active accounts.
        for scope in self.auth.visible_accounts() {
            if self.auth.access(&scope) != AccountAccess::Active {
                self.emit_account(&scope);
            }
        }
        Ok(())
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
                self.apply(effects);
                let keys: Vec<PeerKey> = self
                    .peers
                    .keys()
                    .filter(|key| key.scope == *scope)
                    .cloned()
                    .collect();
                for key in &keys {
                    self.peers.remove(key);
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
                    for (key, peer) in &mut self.peers {
                        if key.scope == scope {
                            let auth = ConnectionAuth::Native(access_token.as_deref());
                            let _ = peer.on_input(PeerInput::CredentialsChanged(auth), self.now_ms);
                            self.sockets.pump(key, peer);
                        }
                    }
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

    async fn finish_sign_in(&mut self, grant: SessionGrant) -> Result<(), AuthError> {
        let effects = self.auth.complete_sign_in(&mut self.vault, grant).await?;
        self.flow = None;
        self.apply(effects);
        self.emit_step();
        Ok(())
    }

    /// Keep the flow of `origin`, or start a new one, and give the adapter a fresh nonce.
    fn ensure_flow(&mut self, origin: CanonicalOrigin) {
        if self
            .flow
            .as_ref()
            .is_none_or(|flow| *flow.origin() != origin)
        {
            self.flow = Some(SignInFlow::new(origin, false));
        }
        self.adapter
            .set_login_nonce(uuid::Uuid::new_v4().as_hyphenated().to_string());
    }

    async fn start_oauth(
        &mut self,
        origin: CanonicalOrigin,
        provider: &str,
    ) -> Result<(), AuthError> {
        self.ensure_flow(origin);
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::InvalidStep);
        };
        let url = flow.start_oauth(&mut self.adapter, provider, "").await?;
        // Every provider, Apple included, signs in through a Custom Tab and returns through
        // `affine://authentication`.
        self.emit(json!({ "type": "authorize", "url": url, "callbackScheme": "affine" }));
        self.emit_step();
        Ok(())
    }

    async fn sign_in(
        &mut self,
        origin: CanonicalOrigin,
        action: SignInAction,
        now_ms: i64,
    ) -> Result<(), AuthError> {
        self.ensure_flow(origin);
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::InvalidStep);
        };
        let port = &mut self.adapter;
        let grant = match action {
            SignInAction::Email(email) => {
                flow.submit_email(port, &email, now_ms).await?;
                None
            }
            SignInAction::Password(password) => Some(flow.submit_password(port, password).await?),
            SignInAction::Code(code) => Some(flow.submit_code(port, code).await?),
            SignInAction::RequestCode => {
                flow.request_code(port, now_ms).await?;
                None
            }
            SignInAction::RequestMagicLink => {
                let nonce = uuid::Uuid::new_v4().as_hyphenated().to_string();
                flow.request_magic_link(port, Some(nonce), now_ms).await?;
                None
            }
            SignInAction::Cancel => {
                flow.cancel();
                None
            }
        };
        match grant {
            Some(grant) => self.finish_sign_in(grant).await,
            None => {
                self.emit_step();
                Ok(())
            }
        }
    }

    async fn complete_oauth(&mut self, code: String, state: &str) -> Result<(), AuthError> {
        let Some(flow) = self.flow.as_mut() else {
            return Err(AuthError::CallbackMismatch);
        };
        let grant = flow.complete_oauth(&mut self.adapter, code, state).await?;
        self.finish_sign_in(grant).await
    }

    async fn open_url(&mut self, url: &str) -> Result<(), AuthError> {
        let parsed = parse_auth_callback(url).ok_or(AuthError::CallbackMismatch)?;
        let flow_origin = self.flow.as_ref().map(|flow| flow.origin().clone());
        if parsed
            .server
            .as_ref()
            .is_some_and(|server| Some(server) != flow_origin.as_ref())
        {
            return Err(AuthError::CallbackMismatch);
        }
        match parsed.callback {
            AuthCallback::OAuth { code, state, .. } => self.complete_oauth(code, &state).await,
            AuthCallback::MagicLink { email, token } => {
                let Some(flow) = self.flow.as_mut() else {
                    return Err(AuthError::CallbackMismatch);
                };
                let grant = flow
                    .complete_magic_link(&mut self.adapter, &email, token)
                    .await?;
                self.finish_sign_in(grant).await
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
        self.bind_account(scope);
        let observed = self.auth.generation(scope).unwrap_or_default();
        let outcome = self
            .auth
            .refresh(&mut self.vault, &mut self.adapter, scope, observed)
            .await;
        let access_token = match outcome {
            Ok(
                RefreshOutcome::Refreshed { access_token, .. }
                | RefreshOutcome::Joined { access_token, .. },
            ) => access_token,
            Err(err) => {
                if matches!(err, AuthError::Remote(RemoteError::SessionExpired)) {
                    self.auth.on_session_expired(scope);
                }
                self.emit_account(scope);
                return Err(err);
            }
        };
        self.apply(vec![AuthEffect::ResumeSync {
            scope: scope.clone(),
            access_token,
        }]);
        Ok(())
    }

    fn connect_workspace(&mut self, scope: AccountScope, workspace_id: String, now_ms: i64) {
        if self.auth.workspace_access(&scope, &workspace_id) == AccountAccess::Sealed {
            self.apply(vec![AuthEffect::Seal {
                scope,
                workspace_id: Some(workspace_id),
            }]);
            return;
        }
        let mut peer = LegacyDocumentPeer::new(
            scope.clone(),
            SpaceKind::Workspace(workspace_id.clone()),
            IdConverter::new(workspace_id.clone()),
        );
        let token = self.auth.access_token(&scope).map(str::to_owned);
        let auth = ConnectionAuth::Native(token.as_deref());
        let _ = peer.on_input(PeerInput::Connect(auth), now_ms);
        let key = PeerKey {
            scope,
            workspace_id,
        };
        // A second connect of the same workspace of the same account replaces its socket.
        self.sockets.close(&key);
        self.sockets.pump(&key, &mut peer);
        self.peers.insert(key, peer);
        self.emit_peer_count();
    }

    /// Tell the host how many workspaces are connected, so it ticks only while one is.
    fn emit_peer_count(&self) {
        self.emit(json!({ "type": "syncPeers", "count": self.peers.len() }));
    }

    fn socket(&mut self, connection: u64, frame: &WsFrame, now_ms: i64) {
        let Some(key) = self.sockets.owner(connection).cloned() else {
            return;
        };
        let Some(peer) = self.peers.get_mut(&key) else {
            return;
        };
        let _ = self.sockets.deliver(connection, frame, peer, now_ms);
        let state = format!("{:?}", peer.state());
        let pending = peer.pending_pushes();
        self.emit(json!({
            "type": "workspaceSync",
            "origin": key.scope.origin.as_str(),
            "userId": key.scope.user_id,
            "workspaceId": key.workspace_id,
            "connection": connection,
            "state": state,
            "pendingPushes": pending,
        }));
        self.drain_peer(&key);
    }

    /// Send the events of a peer to the shell.
    fn drain_peer(&mut self, key: &PeerKey) {
        let Some(peer) = self.peers.get_mut(key) else {
            return;
        };
        for event in peer.drain_events() {
            if !self.on_peer_event(key, &event) {
                return;
            }
        }
    }

    /// Send one peer event to the shell, and return `false` when the event closed the peer.
    ///
    /// An expired session asks the account to sign in again. A revoked permission for one
    /// document keeps the workspace connected. A revoked permission for the workspace seals it,
    /// stops its sync, and closes its socket.
    fn on_peer_event(&mut self, key: &PeerKey, event: &PeerSyncEvent) -> bool {
        self.emit(events::peer_event(key, event));
        match event {
            PeerSyncEvent::AuthRequired { .. } => {
                self.auth.on_session_expired(&key.scope);
                self.emit_account(&key.scope);
            }
            PeerSyncEvent::PermissionRevoked { address: None } => {
                let effects = self
                    .auth
                    .on_permission_revoked(&key.scope, Some(&key.workspace_id));
                self.apply(effects);
                if self.peers.remove(key).is_some() {
                    self.sockets.close(key);
                    self.emit_peer_count();
                }
                return false;
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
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
            let path = url.trim_start_matches("https://app.affine.pro");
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

    #[test]
    fn oauth_callback_signs_in_and_rust_owns_the_refresh() {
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
        worker.connect_workspace(scope.clone(), "ws".into(), NOW);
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
        worker.connect_workspace(scope.clone(), key.workspace_id.clone(), NOW);
        let (events, calls) = posted(&host);
        assert!(worker.peers.is_empty());
        assert!(calls.is_empty());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "accessChanged");
        assert_eq!(events[0]["workspaceId"], "ws");
        assert_eq!(events[0]["access"], "sealed");

        worker.connect_workspace(scope.clone(), "other-ws".into(), NOW);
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
        worker.connect_workspace(scope, key.workspace_id.clone(), NOW);
        let (_, calls) = posted(&host);
        assert!(matches!(calls.as_slice(), [HostCallKind::WsOpen { .. }]));
        assert_eq!(worker.peers.len(), 2);
        assert!(worker.peers.contains_key(&key));
        let _ = std::fs::remove_dir_all(&files);
    }
}

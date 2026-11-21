//! In-memory ports for deterministic account, sync, and upload tests.

#![allow(dead_code)]

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use affine_store::{AccountScope, CanonicalOrigin, DocAddress, PeerSyncEvent, PeerSyncState};

use crate::{
    auth::{AccountCredentials, CredentialVault, VaultError, VaultFuture},
    enable_cloud::{CloudCopySource, SourceBlob, SourceDoc, SourceFuture},
    remote::{
        AccountProfile, AuthorizedBlobSource, BlobPort, BlobReceipt, BlobReceiptKind, CaptchaProof,
        CatalogPort, DocumentPeer, LoginExchange, LoginMethod, LoginPreflight, OAuthStart,
        PeerInput, PeerTransportAction, PushUpdate, Quota, RefreshAttempt, RefreshCredential,
        RemoteError, RemoteFuture, RemoteResult, RemoteWorkspace, SessionCredentials, SessionGrant,
        SessionInfo, SessionPort,
    },
};

/// Run a future whose ports answer at once.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("in-memory ports never wait"),
    }
}

pub fn scope(user: &str) -> AccountScope {
    AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: user.into(),
    }
}

pub fn tokens(access: &str, refresh: &str) -> SessionCredentials {
    SessionCredentials::Tokens {
        access_token: access.into(),
        refresh_token: refresh.into(),
        access_expires_at_ms: None,
    }
}

pub fn grant(user: &str, session: &str, access: &str, refresh: &str) -> SessionGrant {
    SessionGrant {
        scope: scope(user),
        session: SessionInfo {
            id: session.into(),
            device_name: None,
            platform: None,
            app_version: None,
            last_seen_at_ms: None,
            expires_at_ms: None,
            current: true,
        },
        credentials: tokens(access, refresh),
    }
}

#[derive(Default)]
pub struct MemoryVault {
    pub records: BTreeMap<AccountScope, AccountCredentials>,
    pub locked: bool,
    pub writes: usize,
    pub signed_out: BTreeSet<AccountScope>,
}

impl MemoryVault {
    fn check(&self) -> Result<(), VaultError> {
        if self.locked {
            Err(VaultError::TemporarilyUnavailable)
        } else {
            Ok(())
        }
    }
}

impl CredentialVault for MemoryVault {
    fn accounts<'a>(&'a mut self) -> VaultFuture<'a, Vec<AccountScope>> {
        let result = self
            .check()
            .map(|()| self.records.keys().cloned().collect());
        Box::pin(async move { result })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let result = self
            .check()
            .and_then(|()| self.records.get(scope).cloned().ok_or(VaultError::NotFound));
        Box::pin(async move { result })
    }

    fn compare_and_swap<'a>(
        &'a mut self,
        expected_generation: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'a, ()> {
        let result = self.check().and_then(|()| {
            let current = self.records.get(&next.scope).map(|r| r.generation);
            if current != expected_generation {
                return Err(VaultError::GenerationConflict { current });
            }
            self.writes += 1;
            self.records.insert(next.scope.clone(), next);
            Ok(())
        });
        Box::pin(async move { result })
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        let result = self.check().and_then(|()| {
            let current = self.records.get(scope).map(|r| r.generation);
            if current != Some(expected_generation) {
                return Err(VaultError::GenerationConflict { current });
            }
            self.records.remove(scope);
            Ok(())
        });
        Box::pin(async move { result })
    }

    fn signed_out<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, bool> {
        let result = self.check().map(|()| self.signed_out.contains(scope));
        Box::pin(async move { result })
    }

    fn set_signed_out<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        signed_out: bool,
    ) -> VaultFuture<'a, ()> {
        let result = self.check().map(|()| {
            if signed_out {
                self.signed_out.insert(scope.clone());
            } else {
                self.signed_out.remove(scope);
            }
        });
        Box::pin(async move { result })
    }
}

/// A session port that answers from scripts and records what it was asked.
#[derive(Default)]
pub struct ScriptedSessionPort {
    pub refresh_results: VecDeque<RemoteResult<SessionGrant>>,
    /// Attempt ID and refresh token of each refresh request.
    pub refresh_calls: Vec<(String, Option<String>)>,
    pub preflight_methods: Vec<LoginMethod>,
    pub exchanges: Vec<String>,
    pub exchange_user: String,
    pub sent_codes: usize,
    pub sent_links: usize,
    pub captchas: usize,
    pub sign_outs: Vec<String>,
    pub sign_out_error: Option<RemoteError>,
    pub revoke_all_calls: usize,
    pub revoke_all_results: VecDeque<RemoteResult<()>>,
}

impl SessionPort for ScriptedSessionPort {
    fn preflight<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, LoginPreflight> {
        let methods = self.preflight_methods.clone();
        Box::pin(async move {
            Ok(LoginPreflight {
                attempt_id: "preflight".into(),
                methods,
            })
        })
    }

    fn send_verification_code<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, String> {
        self.sent_codes += 1;
        self.captchas += usize::from(captcha.is_some());
        let id = format!("code-{}", self.sent_codes);
        Box::pin(async move { Ok(id) })
    }

    fn send_magic_link<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        _login: &'a str,
        _client_nonce: Option<&'a str>,
        captcha: Option<CaptchaProof>,
    ) -> RemoteFuture<'a, ()> {
        self.sent_links += 1;
        self.captchas += usize::from(captcha.is_some());
        Box::pin(async { Ok(()) })
    }

    fn start_oauth<'a>(
        &'a mut self,
        _origin: &'a CanonicalOrigin,
        provider: &'a str,
        _redirect_uri: &'a str,
    ) -> RemoteFuture<'a, OAuthStart> {
        let start = OAuthStart {
            authorization_url: format!("https://idp.example.com/{provider}"),
            state: format!("state-{provider}"),
        };
        Box::pin(async move { Ok(start) })
    }

    fn exchange<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        exchange: LoginExchange,
    ) -> RemoteFuture<'a, SessionGrant> {
        let label = match exchange {
            LoginExchange::Password { password, .. } => format!("password:{password}"),
            LoginExchange::VerificationCode { attempt_id, code } => {
                format!("code:{attempt_id}:{code}")
            }
            LoginExchange::MagicLink { code, .. } => format!("link:{code}"),
            LoginExchange::OpenAppCode { code, .. } => format!("app:{code}"),
            LoginExchange::OAuth { provider, code, .. } => format!("oauth:{provider}:{code}"),
        };
        self.exchanges.push(label);
        let mut grant = grant(&self.exchange_user, "s-1", "access", "refresh");
        grant.scope.origin = origin.clone();
        Box::pin(async move { Ok(grant) })
    }

    fn refresh<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        attempt: RefreshAttempt,
    ) -> RemoteFuture<'a, SessionGrant> {
        let token = match attempt.credential {
            RefreshCredential::Cookie => None,
            RefreshCredential::RefreshToken(token) => Some(token),
        };
        self.refresh_calls.push((attempt.refresh_attempt_id, token));
        let result = self
            .refresh_results
            .pop_front()
            .unwrap_or(Err(RemoteError::TransientNetwork));
        Box::pin(async move { result })
    }

    fn sign_out<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        session_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        self.sign_outs.push(session_id.to_string());
        let result = self.sign_out_error.clone().map_or(Ok(()), Err);
        Box::pin(async move { result })
    }

    fn revoke_all_sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, ()> {
        self.revoke_all_calls += 1;
        let result = self.revoke_all_results.pop_front().unwrap_or(Ok(()));
        Box::pin(async move { result })
    }

    fn sessions<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Vec<SessionInfo>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// A catalog whose create can succeed, fail, or create and then lose the response.
#[derive(Default)]
pub struct MemoryCatalog {
    pub workspaces: Vec<RemoteWorkspace>,
    /// The root update that each create carried, by workspace ID.
    pub roots: BTreeMap<String, Vec<u8>>,
    pub create_results: VecDeque<CreateOutcome>,
    pub creates: usize,
}

pub enum CreateOutcome {
    Created,
    CreatedButLost,
    Fail(RemoteError),
}

impl CatalogPort for MemoryCatalog {
    fn list_workspaces<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
    ) -> RemoteFuture<'a, Vec<RemoteWorkspace>> {
        let list = self.workspaces.clone();
        Box::pin(async move { Ok(list) })
    }

    fn create_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _name: &'a str,
        init_update_v1: Option<Vec<u8>>,
    ) -> RemoteFuture<'a, RemoteWorkspace> {
        self.creates += 1;
        let id = format!("cloud-{}", self.creates);
        // The catalog of `0.27.5` has no workspace names: the adapter reports the ID.
        let workspace = RemoteWorkspace {
            id: id.clone(),
            name: id.clone(),
            read_only: false,
        };
        let result = match self
            .create_results
            .pop_front()
            .unwrap_or(CreateOutcome::Created)
        {
            CreateOutcome::Created => {
                self.roots.insert(id, init_update_v1.unwrap_or_default());
                self.workspaces.push(workspace.clone());
                Ok(workspace)
            }
            CreateOutcome::CreatedButLost => {
                self.roots.insert(id, init_update_v1.unwrap_or_default());
                self.workspaces.push(workspace);
                Err(RemoteError::TransientNetwork)
            }
            CreateOutcome::Fail(err) => Err(err),
        };
        Box::pin(async move { result })
    }

    fn delete_workspace<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _workspace_id: &'a str,
    ) -> RemoteFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn account_profile<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> RemoteFuture<'a, AccountProfile> {
        let profile = AccountProfile {
            id: scope.user_id.clone(),
            email: None,
            name: None,
            avatar_url: None,
        };
        Box::pin(async move { Ok(profile) })
    }

    fn quota<'a>(&'a mut self, _scope: &'a AccountScope) -> RemoteFuture<'a, Quota> {
        Box::pin(async {
            Ok(Quota {
                storage_used_bytes: 0,
                storage_limit_bytes: None,
            })
        })
    }
}

/// A blob port that keeps uploads and answers with scripted errors first.
#[derive(Default)]
pub struct MemoryBlobs {
    pub stored: BTreeMap<(String, String), Vec<u8>>,
    pub errors: VecDeque<RemoteError>,
    pub uploads: usize,
    /// Answer every upload with a receipt for another key.
    pub wrong_receipt: bool,
}

impl BlobPort for MemoryBlobs {
    fn upload<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
        _mime: &'a str,
        bytes: Vec<u8>,
    ) -> RemoteFuture<'a, BlobReceipt> {
        self.uploads += 1;
        let result = match self.errors.pop_front() {
            Some(err) => Err(err),
            None => {
                self.stored
                    .insert((workspace_id.to_string(), key.to_string()), bytes);
                Ok(BlobReceipt {
                    scope: scope.clone(),
                    workspace_id: workspace_id.to_string(),
                    key: if self.wrong_receipt {
                        "other".into()
                    } else {
                        key.to_string()
                    },
                    kind: BlobReceiptKind::Uploaded,
                })
            }
        };
        Box::pin(async move { result })
    }

    fn download<'a>(
        &'a mut self,
        source: &'a AuthorizedBlobSource,
        key: &'a str,
    ) -> RemoteFuture<'a, Vec<u8>> {
        let workspace = match source {
            AuthorizedBlobSource::Current(address)
            | AuthorizedBlobSource::History { address, .. } => match &address.route {
                affine_store::DocRoute::Workspace { id, .. } => id.clone(),
                affine_store::DocRoute::Userspace { id, .. } => id.clone(),
            },
        };
        let result = self
            .stored
            .get(&(workspace, key.to_string()))
            .cloned()
            .ok_or_else(|| RemoteError::Protocol("missing blob".into()));
        Box::pin(async move { result })
    }

    fn delete<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        workspace_id: &'a str,
        key: &'a str,
    ) -> RemoteFuture<'a, BlobReceipt> {
        let receipt = BlobReceipt {
            scope: scope.clone(),
            workspace_id: workspace_id.to_string(),
            key: key.to_string(),
            kind: BlobReceiptKind::Deleted,
        };
        Box::pin(async move { Ok(receipt) })
    }
}

/// What a [`RecordingPeer`] was asked to do.
#[derive(Clone, Debug, PartialEq)]
pub enum PeerCall {
    Subscribe(Vec<DocAddress>),
    Unsubscribe(Vec<DocAddress>),
    Load(DocAddress),
    Push(DocAddress, u64),
    Delete(DocAddress),
    RequestAwareness(DocAddress),
    PublishAwareness(DocAddress, i64),
}

#[derive(Default)]
pub struct RecordingPeer {
    pub calls: std::sync::Arc<std::sync::Mutex<Vec<PeerCall>>>,
    pub events: std::sync::Arc<std::sync::Mutex<Vec<PeerSyncEvent>>>,
    pub awareness_updates: std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    /// While set, the peer is offline and refuses awareness like a real peer.
    pub offline: std::sync::Arc<std::sync::Mutex<bool>>,
    pub unsubscribe_on_tick: std::sync::Arc<std::sync::Mutex<Vec<DocAddress>>>,
}

impl RecordingPeer {
    pub fn take_calls(&self) -> Vec<PeerCall> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    pub fn push_event(&self, event: PeerSyncEvent) {
        self.events.lock().unwrap().push(event);
    }

    pub fn handle(&self) -> Self {
        Self {
            calls: self.calls.clone(),
            events: self.events.clone(),
            awareness_updates: self.awareness_updates.clone(),
            offline: self.offline.clone(),
            unsubscribe_on_tick: self.unsubscribe_on_tick.clone(),
        }
    }

    fn record(&self, call: PeerCall) {
        self.calls.lock().unwrap().push(call);
    }
}

impl DocumentPeer for RecordingPeer {
    fn state(&self) -> PeerSyncState {
        if *self.offline.lock().unwrap() {
            PeerSyncState::Offline
        } else {
            PeerSyncState::Ready
        }
    }

    fn pending_pushes(&self) -> usize {
        0
    }

    fn load(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        self.record(PeerCall::Load(address));
        Ok(())
    }

    fn diff(&mut self, address: DocAddress, _sv: Vec<u8>, now_ms: i64) -> RemoteResult<()> {
        self.load(address, now_ms)
    }

    fn push(&mut self, update: PushUpdate, _now_ms: i64) -> RemoteResult<()> {
        self.record(PeerCall::Push(update.address, update.seq.0));
        Ok(())
    }

    fn subscribe(&mut self, addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        self.record(PeerCall::Subscribe(addresses.to_vec()));
        Ok(())
    }

    fn unsubscribe(&mut self, addresses: &[DocAddress], _now_ms: i64) -> RemoteResult<()> {
        self.record(PeerCall::Unsubscribe(addresses.to_vec()));
        Ok(())
    }

    fn delete(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        self.record(PeerCall::Delete(address));
        Ok(())
    }

    fn discard(&mut self, _address: &DocAddress) {}

    fn request_inventory(&mut self, _now_ms: i64) -> RemoteResult<()> {
        Ok(())
    }

    fn request_awareness(&mut self, address: DocAddress, _now_ms: i64) -> RemoteResult<()> {
        if *self.offline.lock().unwrap() {
            return Err(RemoteError::TransientNetwork);
        }
        self.record(PeerCall::RequestAwareness(address));
        Ok(())
    }

    fn publish_awareness(
        &mut self,
        address: DocAddress,
        update_v1: Vec<u8>,
        now_ms: i64,
    ) -> RemoteResult<()> {
        if *self.offline.lock().unwrap() {
            return Err(RemoteError::TransientNetwork);
        }
        self.awareness_updates.lock().unwrap().push(update_v1);
        self.record(PeerCall::PublishAwareness(address, now_ms));
        Ok(())
    }

    fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
        std::mem::take(&mut self.events.lock().unwrap())
    }

    fn on_input(&mut self, input: PeerInput<'_>, now_ms: i64) -> RemoteResult<()> {
        if matches!(input, PeerInput::Tick) {
            let addresses = std::mem::take(&mut *self.unsubscribe_on_tick.lock().unwrap());
            if !addresses.is_empty() {
                self.unsubscribe(&addresses, now_ms)?;
                self.push_event(PeerSyncEvent::Unsubscribed { addresses });
            }
        }
        Ok(())
    }

    fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
        None
    }
}

/// A local workspace for upload tests. Every read is recorded, and nothing writes to it.
#[derive(Default)]
pub struct MemorySource {
    pub workspace_id: String,
    pub docs: BTreeMap<String, SourceDoc>,
    pub blobs: BTreeMap<String, SourceBlob>,
    pub fenced: bool,
    pub fence_changes: usize,
}

impl MemorySource {
    pub fn write(&mut self, key: &str, update: &[u8]) {
        assert!(!self.fenced, "the fence holds local writes");
        let doc = self.docs.entry(key.to_string()).or_insert(SourceDoc {
            update_v1: Vec::new(),
            version: 0,
        });
        doc.update_v1.extend_from_slice(update);
        doc.version += 1;
    }
}

impl CloudCopySource for MemorySource {
    fn local_workspace_id(&self) -> &str {
        &self.workspace_id
    }

    fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>> {
        let list = self
            .docs
            .iter()
            .map(|(key, doc)| (key.clone(), doc.version))
            .collect();
        Box::pin(async move { Ok(list) })
    }

    fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>> {
        let doc = self.docs.get(key).cloned();
        Box::pin(async move { Ok(doc) })
    }

    fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>> {
        let keys = self.blobs.keys().cloned().collect();
        Box::pin(async move { Ok(keys) })
    }

    fn read_blob<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceBlob>> {
        let blob = self.blobs.get(key).cloned();
        Box::pin(async move { Ok(blob) })
    }

    fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()> {
        self.fenced = fenced;
        self.fence_changes += 1;
        Box::pin(async { Ok(()) })
    }
}

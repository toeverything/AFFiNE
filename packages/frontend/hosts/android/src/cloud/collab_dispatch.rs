//! Shared worker dispatch, active-runtime stack, and anonymous published-document reader for
//! Android collaboration ports.

use std::sync::{Arc, Mutex, OnceLock, mpsc};

use affine_client::{
    auth::{AccountAccess, SignInStep},
    remote::{
        OpaqueEventHub, PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead,
        PublicDocReader, RemoteError, RemoteFuture,
    },
};

pub(super) fn access_name(access: AccountAccess) -> &'static str {
    match access {
        AccountAccess::Active => "active",
        AccountAccess::ReauthRequired => "reauth_required",
        AccountAccess::VaultLocked => "vault_locked",
        AccountAccess::Sealed => "sealed",
        AccountAccess::SignedOut => "signed_out",
    }
}

pub(super) fn step_name(step: &SignInStep) -> &'static str {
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
use affine_compat_v027::{
    CompatV027Adapter, CompatV027PublicReader,
    api_client::ApiClientKind,
    http::{
        HttpClient, NativeClient, NativePlatform, RawHttpRequest, RawHttpResponse, RawHttpTransport,
    },
};
use affine_store::AccountScope;
use futures::channel::oneshot;

use super::{
    host_calls::HostCalls,
    runtime::{CloudCommand, SharedPeer, SignInAction},
    transport::{AndroidHttpTransport, PeerKey},
};

pub(super) enum WorkerMsg {
    Command(CloudCommand, i64, u64),
    /// Connect the peer that a workspace session of the shell holds.
    AttachPeer {
        key: PeerKey,
        slot: SharedPeer,
    },
    /// The workspace session of `slot` left its workspace.
    ReleasePeer {
        key: PeerKey,
        slot: SharedPeer,
    },
    /// Send the frames and the events that a workspace session's calls queued.
    PumpPeer(PeerKey),
    LookupToken {
        scope: AccountScope,
        reply: oneshot::Sender<Option<(String, u64)>>,
    },
    HandleCollabUnauthorized {
        scope: AccountScope,
        observed_generation: u64,
        now_ms: i64,
        reply: oneshot::Sender<Option<String>>,
    },
}

pub(super) struct CloudDispatch {
    pub(super) host: Arc<HostCalls>,
    pub(super) commands: Mutex<Option<mpsc::Sender<WorkerMsg>>>,
    pub(super) installation_id: String,
    pub(super) device_name: Option<String>,
}

pub(super) fn current_epoch_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Process-wide custom Socket.IO event hub shared by the Android shell and its cloud document peers.
pub fn active_opaque_events() -> OpaqueEventHub {
    static HUB: OnceLock<OpaqueEventHub> = OnceLock::new();
    HUB.get_or_init(|| OpaqueEventHub::new(affine_compat_v027::sync::is_reserved_event))
        .clone()
}

impl CloudDispatch {
    fn clone_sender(&self) -> Option<mpsc::Sender<WorkerMsg>> {
        self.commands
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn native_client(&self) -> HttpClient {
        HttpClient::Native(NativeClient {
            installation_id: self.installation_id.clone(),
            platform: NativePlatform::Android,
            device_name: self.device_name.clone(),
        })
    }

    pub(super) fn unscoped_adapter(&self) -> CompatV027Adapter<AndroidHttpTransport> {
        CompatV027Adapter::new(
            AndroidHttpTransport::new(self.host.clone()),
            self.native_client(),
            current_epoch_ms(),
        )
    }

    pub(super) fn scoped_adapter(
        &self,
        scope: &AccountScope,
        token: String,
    ) -> CompatV027Adapter<AndroidHttpTransport> {
        let mut adapter = self.unscoped_adapter();
        adapter.bind_bearer(Some((scope.clone(), token)));
        adapter
    }

    /// Hand `msg` to the worker. Returns `false` once the runtime closed.
    pub(super) fn send_msg(&self, msg: WorkerMsg) -> bool {
        self.clone_sender()
            .is_some_and(|sender| sender.send(msg).is_ok())
    }

    pub(super) fn send_command(&self, command: CloudCommand, now_ms: i64) -> bool {
        self.send_command_with_attempt(command, now_ms).is_some()
    }

    pub(super) fn send_command_with_attempt(
        &self,
        command: CloudCommand,
        now_ms: i64,
    ) -> Option<u64> {
        let commands = self
            .commands
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let sender = commands.as_ref()?;
        // The attempt rises under the lock, so the attempts keep the order of the queue.
        let attempt = match &command {
            CloudCommand::StartOAuth { .. }
            | CloudCommand::SignIn {
                action:
                    SignInAction::Email(_) | SignInAction::EmailWithCaptcha(_) | SignInAction::Cancel,
                ..
            } => self.host.raise_auth_attempt(),
            _ => self.host.auth_attempt(),
        };
        sender
            .send(WorkerMsg::Command(command, now_ms, attempt))
            .ok()?;
        Some(attempt)
    }

    pub(super) fn close(self: &Arc<Self>) {
        unregister_active_cloud(self);
        let mut commands = self
            .commands
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if commands.take().is_some() {
            self.host.raise_auth_attempt();
        }
        drop(commands);
        self.host.close();
    }
}

fn active_slot() -> &'static Mutex<Vec<Arc<CloudDispatch>>> {
    static ACTIVE: OnceLock<Mutex<Vec<Arc<CloudDispatch>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(Vec::new()))
}

pub(super) fn register_active_cloud(dispatch: Arc<CloudDispatch>) {
    active_slot()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .push(dispatch);
}

pub(super) fn unregister_active_cloud(dispatch: &Arc<CloudDispatch>) {
    active_slot()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .retain(|current| !Arc::ptr_eq(current, dispatch));
}

pub(super) fn current_dispatch() -> Option<Arc<CloudDispatch>> {
    active_slot()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .last()
        .cloned()
}

#[cfg(test)]
pub(crate) fn active_cloud_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

pub(super) async fn lookup_token(
    dispatch: &CloudDispatch,
    scope: &AccountScope,
) -> Result<Option<(String, u64)>, RemoteError> {
    let (tx, rx) = oneshot::channel();
    {
        let sender = dispatch
            .clone_sender()
            .ok_or(RemoteError::TransientNetwork)?;
        if sender
            .send(WorkerMsg::LookupToken {
                scope: scope.clone(),
                reply: tx,
            })
            .is_err()
        {
            return Err(RemoteError::TransientNetwork);
        }
    }
    rx.await.map_err(|_| RemoteError::TransientNetwork)
}

pub(super) async fn handle_unauthorized(
    dispatch: &CloudDispatch,
    scope: &AccountScope,
    observed_generation: u64,
) -> Option<String> {
    let (tx, rx) = oneshot::channel();
    {
        let sender = dispatch.clone_sender()?;
        if sender
            .send(WorkerMsg::HandleCollabUnauthorized {
                scope: scope.clone(),
                observed_generation,
                now_ms: current_epoch_ms(),
                reply: tx,
            })
            .is_err()
        {
            return None;
        }
    }
    rx.await.ok().flatten()
}

/// Late-binding anonymous HTTP transport for production shell initialization.
#[derive(Clone, Copy, Default)]
struct ActivePublicTransport;

impl RawHttpTransport for ActivePublicTransport {
    fn send(&mut self, request: RawHttpRequest) -> RemoteFuture<'_, RawHttpResponse> {
        Box::pin(async move {
            let Some(dispatch) = current_dispatch() else {
                return Err(RemoteError::TransientNetwork);
            };
            let mut transport = AndroidHttpTransport::new(dispatch.host.clone());
            transport.send(request).await
        })
    }
}

/// Strictly anonymous published-document reader that updates its timestamp before each request.
struct AndroidPublicDocReader<T> {
    reader: CompatV027PublicReader<T>,
}

impl<T> AndroidPublicDocReader<T> {
    fn new(transport: T) -> Self {
        Self {
            reader: CompatV027PublicReader::new(
                transport,
                ApiClientKind::Native,
                current_epoch_ms(),
            ),
        }
    }
}

impl<T: RawHttpTransport + Send> PublicDocReader for AndroidPublicDocReader<T> {
    fn head_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        self.reader.set_now_ms(current_epoch_ms());
        self.reader.head_public_doc(address)
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        self.reader.set_now_ms(current_epoch_ms());
        self.reader.fetch_public_doc(address)
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        self.reader.set_now_ms(current_epoch_ms());
        self.reader.fetch_public_blob(address, key)
    }
}

/// Builds the strictly anonymous Android [`PublicDocReader`] wired to the active `CloudRuntime`.
pub fn active_public_doc_reader() -> Box<dyn PublicDocReader + Send> {
    Box::new(AndroidPublicDocReader::new(ActivePublicTransport))
}

/// Builds a strictly anonymous [`PublicDocReader`] bound directly to one `HostCalls` queue.
pub(super) fn runtime_public_doc_reader(host: Arc<HostCalls>) -> Box<dyn PublicDocReader + Send> {
    Box::new(AndroidPublicDocReader::new(AndroidHttpTransport::new(host)))
}

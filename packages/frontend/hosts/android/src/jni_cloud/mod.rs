#![allow(unsafe_code)]

//! Hand-written JNI exports of the cloud runtime (`CloudHostBridge` in `AuthDataStore.kt`).
//!
//! One Kotlin thread loops on `nativeCloudNextCall`, which waits for the next host call and
//! returns its ID (`0` after `nativeCloudClose`). The thread reads the call with the
//! `nativeCloudCall*` accessors, runs it, answers Keystore and HTTP calls with
//! `nativeCloudComplete`, and releases it with `nativeCloudCallRelease`. Runtimes live in a
//! registry of reference-counted handles, so `nativeCloudDestroy` never frees a runtime that
//! another thread still uses.

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};

use affine_client::auth::SignOutChoice;
use affine_store::{AccountScope, CanonicalOrigin};

use crate::{
    cloud::{
        CloudCommand, CloudConfig, CloudRuntime, HostCallKind, HostReply, SignInAction, WsFrame,
    },
    jni_bridge::{JBoolean, JClass, JInt, JLong, JObject, JString, JniEnvPtr, new_jstring},
};

mod stream;

pub use stream::{
    Java_app_affine_pro_host_NativeBridge_nativeCloudStreamChunk,
    Java_app_affine_pro_host_NativeBridge_nativeCloudStreamEnd,
    Java_app_affine_pro_host_NativeBridge_nativeCloudStreamHead,
};
use stream::{body, host_reply, new_jbyte_array, text};

/// The largest body that the host may pass back: 64 MiB, the blob upload limit.
pub(super) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub const CLOUD_CALL_SEAL: JInt = 1;
pub const CLOUD_CALL_HTTP: JInt = 2;
pub const CLOUD_CALL_WS_OPEN: JInt = 3;
pub const CLOUD_CALL_WS_TEXT: JInt = 4;
pub const CLOUD_CALL_WS_BINARY: JInt = 5;
pub const CLOUD_CALL_WS_CLOSE: JInt = 6;
pub const CLOUD_CALL_EVENT: JInt = 7;
pub const CLOUD_CALL_OPEN: JInt = 8;
pub const CLOUD_CALL_HTTP_STREAM_OPEN: JInt = 9;
pub const CLOUD_CALL_HTTP_STREAM_CANCEL: JInt = 10;
pub const CLOUD_CALL_HTTP_STREAM_RESUME: JInt = 11;

/// Text fields of a call for `nativeCloudCallText`.
pub const CLOUD_FIELD_ENDPOINT: JInt = 0;
pub const CLOUD_FIELD_METHOD: JInt = 1;
pub const CLOUD_FIELD_URL: JInt = 2;
pub const CLOUD_FIELD_HEADERS: JInt = 3;
pub const CLOUD_FIELD_ENVELOPE: JInt = 4;

pub(super) struct CloudHandle {
    pub(super) runtime: CloudRuntime,
    taken: Mutex<BTreeMap<u64, HostCallKind>>,
}

fn registry() -> &'static Mutex<BTreeMap<i64, Arc<CloudHandle>>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<i64, Arc<CloudHandle>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

pub(super) fn handle(id: JLong) -> Option<Arc<CloudHandle>> {
    registry()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&id)
        .cloned()
}

pub(crate) fn cloud_create(
    files_dir: PathBuf,
    installation_id: String,
    device_name: Option<String>,
) -> JLong {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let Ok(runtime) = CloudRuntime::start(CloudConfig {
        installation_id,
        device_name,
        files_dir,
    }) else {
        return 0;
    };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    registry()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(
            id,
            Arc::new(CloudHandle {
                runtime,
                taken: Mutex::new(BTreeMap::new()),
            }),
        );
    id
}

pub(crate) fn cloud_close(id: JLong) {
    if let Some(handle) = handle(id) {
        handle.runtime.close();
    }
}

pub(crate) fn cloud_destroy(id: JLong) {
    let removed = registry()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&id);
    if let Some(handle) = removed {
        handle.runtime.close();
    }
}

/// Wait for the next call and keep it until the host releases it. `0` means closed.
pub(crate) fn cloud_next_call(id: JLong) -> u64 {
    let Some(handle) = handle(id) else {
        return 0;
    };
    let Some((call_id, kind)) = handle.runtime.host().next() else {
        return 0;
    };
    handle
        .taken
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(call_id, kind);
    call_id
}

fn with_call<R>(id: JLong, call_id: u64, read: impl FnOnce(&HostCallKind) -> R) -> Option<R> {
    let handle = handle(id)?;
    let taken = handle
        .taken
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    taken.get(&call_id).map(read)
}

pub(crate) fn call_kind(kind: &HostCallKind) -> JInt {
    match kind {
        HostCallKind::Seal { .. } => CLOUD_CALL_SEAL,
        HostCallKind::Http { .. } => CLOUD_CALL_HTTP,
        HostCallKind::WsOpen { .. } => CLOUD_CALL_WS_OPEN,
        HostCallKind::WsSendText { .. } => CLOUD_CALL_WS_TEXT,
        HostCallKind::WsSendBinary { .. } => CLOUD_CALL_WS_BINARY,
        HostCallKind::WsClose { .. } => CLOUD_CALL_WS_CLOSE,
        HostCallKind::Event(_) => CLOUD_CALL_EVENT,
        HostCallKind::Open { .. } => CLOUD_CALL_OPEN,
        HostCallKind::HttpStreamOpen { .. } => CLOUD_CALL_HTTP_STREAM_OPEN,
        HostCallKind::HttpStreamCancel { .. } => CLOUD_CALL_HTTP_STREAM_CANCEL,
        HostCallKind::HttpStreamResume { .. } => CLOUD_CALL_HTTP_STREAM_RESUME,
    }
}

fn header_lines(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .filter(|(name, value)| !(name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n'])))
        .map(|(name, value)| format!("{name}: {value}\n"))
        .collect()
}

pub(crate) fn parse_header_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

pub(crate) fn call_text(kind: &HostCallKind, field: JInt) -> Option<String> {
    match (kind, field) {
        (
            HostCallKind::Seal { endpoint, .. } | HostCallKind::Open { endpoint, .. },
            CLOUD_FIELD_ENDPOINT,
        ) => Some(endpoint.clone()),
        (HostCallKind::Open { envelope, .. }, CLOUD_FIELD_ENVELOPE) => Some(envelope.clone()),
        (
            HostCallKind::Http { method, .. } | HostCallKind::HttpStreamOpen { method, .. },
            CLOUD_FIELD_METHOD,
        ) => Some((*method).to_owned()),
        (
            HostCallKind::Http { url, .. }
            | HostCallKind::HttpStreamOpen { url, .. }
            | HostCallKind::WsOpen { url, .. },
            CLOUD_FIELD_URL,
        ) => Some(url.clone()),
        (
            HostCallKind::Http { headers, .. }
            | HostCallKind::HttpStreamOpen { headers, .. }
            | HostCallKind::WsOpen { headers, .. },
            CLOUD_FIELD_HEADERS,
        ) => Some(header_lines(headers)),
        _ => None,
    }
}

pub(crate) fn call_body(kind: &HostCallKind) -> Option<&[u8]> {
    match kind {
        HostCallKind::Seal { plaintext, .. } => Some(plaintext),
        HostCallKind::Http { body, .. } | HostCallKind::HttpStreamOpen { body, .. } => {
            body.as_deref()
        }
        HostCallKind::WsSendText { text, .. } => Some(text.as_bytes()),
        HostCallKind::WsSendBinary { bytes, .. } => Some(bytes),
        HostCallKind::Event(text) => Some(text.as_bytes()),
        _ => None,
    }
}

fn call_connection(kind: &HostCallKind) -> u64 {
    match kind {
        HostCallKind::HttpStreamOpen { stream, .. }
        | HostCallKind::HttpStreamCancel { stream }
        | HostCallKind::HttpStreamResume { stream } => *stream,
        HostCallKind::WsOpen { connection, .. }
        | HostCallKind::WsSendText { connection, .. }
        | HostCallKind::WsSendBinary { connection, .. }
        | HostCallKind::WsClose { connection } => *connection,
        _ => 0,
    }
}

pub(crate) fn cloud_release(id: JLong, call_id: u64) {
    if let Some(handle) = handle(id) {
        handle
            .taken
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&call_id);
    }
}

pub(crate) fn cloud_complete(id: JLong, call_id: u64, reply: HostReply) -> bool {
    handle(id).is_some_and(|handle| handle.runtime.host().complete(call_id, reply))
}

pub(crate) fn cloud_send(id: JLong, command: Option<CloudCommand>, now_ms: i64) -> bool {
    match (handle(id), command) {
        (Some(handle), Some(command)) => handle.runtime.send(command, now_ms),
        _ => false,
    }
}

pub(crate) fn sign_in_action(action: JInt, text: Option<String>) -> Option<SignInAction> {
    match (action, text) {
        (1, Some(text)) => Some(SignInAction::Email(text)),
        (2, Some(text)) => Some(SignInAction::Password(text)),
        (3, Some(text)) => Some(SignInAction::Code(text)),
        (4, _) => Some(SignInAction::RequestCode),
        (5, _) => Some(SignInAction::RequestMagicLink),
        (6, _) => Some(SignInAction::Cancel),
        _ => None,
    }
}

pub(crate) fn socket_frame(kind: JInt, data: Vec<u8>) -> Option<WsFrame> {
    match kind {
        1 => Some(WsFrame::Opened),
        2 => String::from_utf8(data).ok().map(WsFrame::Text),
        3 => Some(WsFrame::Binary(data)),
        4 => Some(WsFrame::Closed(String::from_utf8_lossy(&data).into_owned())),
        _ => None,
    }
}

pub(crate) fn sign_out_choice(code: JInt) -> Option<Option<SignOutChoice>> {
    match code {
        0 => Some(None),
        1 => Some(Some(SignOutChoice::WaitUntilSynced)),
        2 => Some(Some(SignOutChoice::SaveLocalCopyThenSignOut)),
        3 => Some(Some(SignOutChoice::DiscardUnsyncedAndSignOut)),
        _ => None,
    }
}

fn origin(text: Option<String>) -> Option<CanonicalOrigin> {
    text.and_then(|text| CanonicalOrigin::parse(&text).ok())
}

fn scope(origin_text: Option<String>, user_id: Option<String>) -> Option<AccountScope> {
    Some(AccountScope {
        origin: origin(origin_text)?,
        user_id: user_id.filter(|id| !id.is_empty())?,
    })
}

// JNI glue.

/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCreate(
    env: JniEnvPtr,
    _class: JClass,
    files_dir: JString,
    installation_id: JString,
    device_name: JString,
) -> JLong {
    let (Some(files_dir), Some(installation_id)) = (unsafe { text(env, files_dir) }, unsafe {
        text(env, installation_id)
    }) else {
        return 0;
    };
    cloud_create(PathBuf::from(files_dir), installation_id, unsafe {
        text(env, device_name)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudClose(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) {
    cloud_close(handle);
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudDestroy(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) {
    cloud_destroy(handle);
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudNextCall(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JLong {
    cloud_next_call(handle) as JLong
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCallKind(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
) -> JInt {
    with_call(handle, call as u64, call_kind).unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCallConnection(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
) -> JLong {
    with_call(handle, call as u64, call_connection).unwrap_or(0) as JLong
}

/// # Safety
/// `env` must be a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCallText(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
    field: JInt,
) -> JString {
    match with_call(handle, call as u64, |kind| call_text(kind, field)).flatten() {
        Some(value) => unsafe { new_jstring(env, &value) },
        None => core::ptr::null_mut(),
    }
}

/// # Safety
/// `env` must be a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCallBody(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
) -> JObject {
    with_call(handle, call as u64, |kind| {
        call_body(kind).map(|bytes| unsafe { new_jbyte_array(env, bytes) })
    })
    .flatten()
    .unwrap_or(core::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCallRelease(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
) {
    cloud_release(handle, call as u64);
}

/// Answer a Keystore call (`0` done, `1` corrupt envelope, `2` key unavailable) or an HTTP
/// call (the status, or a negative value for a transport failure).
///
/// # Safety
/// Pass a valid `JNIEnv*` as `env`. Pass null or a `jstring` as `headers`.
/// Pass a `jbyteArray` as `response`. Null reports a read failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudComplete(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    call: JLong,
    status: JLong,
    headers: JString,
    response: JObject,
) -> JBoolean {
    let reply = unsafe { host_reply(env, status, headers, response) };
    JBoolean::from(cloud_complete(handle, call as u64, reply))
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudRestore(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    now_ms: JLong,
) -> JBoolean {
    JBoolean::from(cloud_send(handle, Some(CloudCommand::Restore), now_ms))
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudStartOAuth(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    provider: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = origin(unsafe { text(env, origin_text) })
        .zip(unsafe { text(env, provider) })
        .map(|(origin, provider)| CloudCommand::StartOAuth { origin, provider });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// `action`: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic link, 6 cancel.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudSignIn(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    action: JInt,
    value: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = origin(unsafe { text(env, origin_text) })
        .zip(sign_in_action(action, unsafe { text(env, value) }))
        .map(|(origin, action)| CloudCommand::SignIn { origin, action });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// Pass an `affine://authentication` URL to the sign-in flow. Returns `false` for any other
/// URL. The caller never logs the URL.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `url` null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudOpenUrl(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    url: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = unsafe { text(env, url) }
        .filter(|url| crate::cloud::is_auth_callback(url))
        .map(CloudCommand::OpenUrl);
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudRefresh(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    user_id: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = scope(unsafe { text(env, origin_text) }, unsafe {
        text(env, user_id)
    })
    .map(CloudCommand::Refresh);
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// `choice`: 0 none, 1 wait until synced, 2 save a local copy, 3 discard unsynced changes.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudSignOut(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    user_id: JString,
    pending_unsynced: JLong,
    choice: JInt,
    now_ms: JLong,
) -> JBoolean {
    let command = scope(unsafe { text(env, origin_text) }, unsafe {
        text(env, user_id)
    })
    .zip(sign_out_choice(choice))
    .map(|(scope, choice)| CloudCommand::SignOut {
        scope,
        pending_unsynced: usize::try_from(pending_unsynced.max(0)).unwrap_or(usize::MAX),
        choice,
    });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudCompleteLocalCopySignOut(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    user_id: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = scope(unsafe { text(env, origin_text) }, unsafe {
        text(env, user_id)
    })
    .map(CloudCommand::CompleteLocalCopySignOut);
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudConnectWorkspace(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    user_id: JString,
    workspace_id: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = scope(unsafe { text(env, origin_text) }, unsafe {
        text(env, user_id)
    })
    .zip(unsafe { text(env, workspace_id) }.filter(|id| !id.is_empty()))
    .map(|(scope, workspace_id)| CloudCommand::ConnectWorkspace {
        scope,
        workspace_id,
    });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// Close the sync socket of one workspace of one account.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudDisconnectWorkspace(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    origin_text: JString,
    user_id: JString,
    workspace_id: JString,
    now_ms: JLong,
) -> JBoolean {
    let command = scope(unsafe { text(env, origin_text) }, unsafe {
        text(env, user_id)
    })
    .zip(unsafe { text(env, workspace_id) }.filter(|id| !id.is_empty()))
    .map(|(scope, workspace_id)| CloudCommand::DisconnectWorkspace {
        scope,
        workspace_id,
    });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

/// Advance the timers of the connected workspaces. The host calls it about once a second
/// while the last `syncPeers` event reported a nonzero count.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudTick(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    now_ms: JLong,
) -> JBoolean {
    JBoolean::from(cloud_send(handle, Some(CloudCommand::Tick), now_ms))
}

/// The current sign-in attempt, or `-1` for a destroyed runtime. The host opens the page of
/// an `authorize` event only while its `attempt` is still this one.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudAuthAttempt(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JLong {
    self::handle(handle).map_or(-1, |handle| handle.runtime.current_auth_attempt() as JLong)
}

/// `kind`: 1 opened, 2 text frame, 3 binary frame, 4 closed (`data` holds the reason).
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `data` null or a valid `jbyteArray`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudSocketEvent(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    connection: JLong,
    kind: JInt,
    data: JObject,
    now_ms: JLong,
) -> JBoolean {
    let bytes = if data.is_null() && matches!(kind, 1 | 4) {
        Some(Vec::new())
    } else {
        unsafe { body(env, data) }
    };
    let command = bytes
        .and_then(|bytes| socket_frame(kind, bytes))
        .map(|frame| CloudCommand::Socket {
            connection: connection as u64,
            frame,
        });
    JBoolean::from(cloud_send(handle, command, now_ms))
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;

    use crate::jni_bridge::JSize;

    use super::{
        stream::{JNI_EXCEPTION_CHECK_INDEX, body_prefix},
        *,
    };

    #[test]
    fn reply_bodies_keep_empty_arrays_and_report_read_errors() {
        thread_local! {
            static EXCEPTION_PENDING: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
        }

        unsafe extern "C" fn array_len(_env: JniEnvPtr, array: JObject) -> JSize {
            EXCEPTION_PENDING.set(false);
            (array as usize - 1) as JSize
        }

        unsafe extern "C" fn read_region(
            _env: JniEnvPtr,
            _array: JObject,
            _start: JSize,
            _len: JSize,
            _out: *mut i8,
        ) {
            EXCEPTION_PENDING.set(true);
        }

        unsafe extern "C" fn exception_pending(_env: JniEnvPtr) -> JBoolean {
            JBoolean::from(EXCEPTION_PENDING.get())
        }

        let mut vtable = [core::ptr::null::<c_void>(); JNI_EXCEPTION_CHECK_INDEX + 1];
        vtable[171] = array_len as *const c_void;
        vtable[200] = read_region as *const c_void;
        vtable[JNI_EXCEPTION_CHECK_INDEX] = exception_pending as *const c_void;
        let table = vtable.as_ptr();
        let env = (&raw const table).cast_mut().cast();
        let array = |len| core::ptr::without_provenance_mut(len + 1);
        let empty = array(0);
        let headers = core::ptr::null_mut();
        assert_eq!(unsafe { body(env, empty) }, Some(Vec::new()));
        assert_eq!(unsafe { host_reply(env, 200, headers, empty) }.status, 200);
        for unreadable in [array(MAX_BODY_BYTES + 1), array(1), core::ptr::null_mut()] {
            assert_eq!(unsafe { body(env, unreadable) }, None);
            assert_eq!(
                unsafe { host_reply(env, 200, headers, unreadable) }.status,
                -1
            );
            assert_eq!(unsafe { host_reply(env, 0, headers, unreadable) }.status, 2);
        }
        assert_eq!(unsafe { body_prefix(env, empty, 0) }, Some(Vec::new()));
        assert_eq!(unsafe { body_prefix(env, empty, -1) }, None);
        assert_eq!(unsafe { body_prefix(env, empty, 1) }, None);
        assert_eq!(
            unsafe { body_prefix(env, array(MAX_BODY_BYTES + 1), (MAX_BODY_BYTES + 1) as JInt) },
            None
        );
    }

    #[test]
    fn registry_hands_out_calls_until_close_and_refuses_bad_input() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let files =
            std::env::temp_dir().join(format!("affine-android-jni-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&files);
        let id = cloud_create(
            files.clone(),
            "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d".into(),
            None,
        );
        assert_ne!(id, 0);
        assert!(cloud_send(id, Some(CloudCommand::Restore), 1));
        // An empty DataStore needs no Keystore call. Restore posts ready before the next
        // command answers with an error event.
        let callback = "affine://authentication?method=oauth&payload=%7B%22code%22%3A%22c%22%2C%22state%22%3A%22s%22%7D";
        assert!(cloud_send(
            id,
            Some(CloudCommand::OpenUrl(callback.into())),
            2
        ));
        let ready = cloud_next_call(id);
        assert_eq!(with_call(id, ready, call_kind), Some(CLOUD_CALL_EVENT));
        let body = with_call(id, ready, |kind| call_body(kind).map(<[u8]>::to_vec))
            .flatten()
            .expect("restore event body");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).expect("restore event JSON"),
            serde_json::json!({ "type": "accountRestore", "state": "ready" }),
        );
        assert!(!cloud_complete(id, ready, HostReply::default()));
        cloud_release(id, ready);
        assert_eq!(with_call(id, ready, call_kind), None);
        let call = cloud_next_call(id);
        assert_eq!(with_call(id, call, call_kind), Some(CLOUD_CALL_EVENT));
        let event = with_call(id, call, |kind| call_body(kind).map(<[u8]>::to_vec)).flatten();
        let event = String::from_utf8(event.unwrap_or_default()).expect("utf8");
        assert!(
            event.contains("\"command\":\"openUrl\"") && !event.contains("\"c\""),
            "{event}"
        );
        assert!(
            !cloud_complete(id, call, HostReply::default()),
            "events take no answer"
        );
        cloud_release(id, call);
        assert_eq!(with_call(id, call, call_kind), None);

        assert_eq!(sign_in_action(1, None), None);
        assert_eq!(sign_in_action(6, None), Some(SignInAction::Cancel));
        assert_eq!(
            sign_out_choice(2),
            Some(Some(SignOutChoice::SaveLocalCopyThenSignOut))
        );
        assert_eq!(sign_out_choice(4), None);
        assert_eq!(socket_frame(2, vec![0xff]), None);
        assert_eq!(
            socket_frame(4, b"bye".to_vec()),
            Some(WsFrame::Closed("bye".into()))
        );
        assert_eq!(
            scope(Some("https://app.affine.pro".into()), Some(String::new())),
            None
        );
        assert_eq!(
            parse_header_lines(&header_lines(&[
                ("a".into(), "1".into()),
                ("bad\n".into(), "x".into()),
                ("b".into(), "x: y".into()),
            ])),
            vec![("a".into(), "1".into()), ("b".into(), "x: y".into())]
        );

        let runtime = handle(id).expect("runtime");
        let host = runtime.runtime.host();
        futures::executor::block_on(async {
            let mut http = Box::pin(host.call(HostCallKind::Http {
                method: "GET",
                url: "https://example.com".into(),
                headers: Vec::new(),
                body: None,
            }));
            let mut open = Box::pin(host.call(HostCallKind::Open {
                endpoint: "https://example.com".into(),
                envelope: String::new(),
            }));
            assert!(futures::poll!(http.as_mut()).is_pending());
            assert!(futures::poll!(open.as_mut()).is_pending());
            let http_call = cloud_next_call(id);
            let open_call = cloud_next_call(id);
            assert_eq!(with_call(id, http_call, call_kind), Some(CLOUD_CALL_HTTP));
            assert_eq!(with_call(id, open_call, call_kind), Some(CLOUD_CALL_OPEN));
            cloud_release(id, http_call);
            cloud_close(id);
            assert!(http.await.is_err());
            assert!(open.await.is_err());
            assert!(!cloud_complete(id, http_call, HostReply::default()));
            assert!(!cloud_complete(id, open_call, HostReply::default()));
            cloud_release(id, open_call);
        });
        assert_eq!(cloud_next_call(id), 0);
        cloud_destroy(id);
        assert!(!cloud_send(id, Some(CloudCommand::Restore), 3));
        let _ = std::fs::remove_dir_all(&files);
    }
}

#![allow(unsafe_code)]

//! C ABI of the cloud runtime (`AffineCloudRuntime` in `include/affine_mobile_host.h`).
//!
//! One Swift thread loops on `affine_ios_cloud_next_call`, runs each call, and answers with
//! `affine_ios_cloud_complete`. `affine_ios_cloud_close` stops the runtime; the loop then gets
//! `NULL` and calls `affine_ios_cloud_destroy` as the last use of the handle.

use std::ffi::{CString, c_char};

use affine_client::auth::SignOutChoice;
use affine_store::{AccountScope, CanonicalOrigin};

use super::{
    cloud::{
        CloudCommand, CloudConfig, CloudRuntime, HostCallKind, HostReply, KeychainOp, SignInAction,
        WsFrame,
    },
    ffi::c_str_opt,
};

pub struct AffineCloudRuntime {
    runtime: CloudRuntime,
}

/// The largest body or stream chunk that the host may pass back: 64 MiB, aligned with Android.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

pub const CLOUD_CALL_KEYCHAIN: u32 = 1;
pub const CLOUD_CALL_HTTP: u32 = 2;
pub const CLOUD_CALL_WS_OPEN: u32 = 3;
pub const CLOUD_CALL_WS_TEXT: u32 = 4;
pub const CLOUD_CALL_WS_BINARY: u32 = 5;
pub const CLOUD_CALL_WS_CLOSE: u32 = 6;
pub const CLOUD_CALL_EVENT: u32 = 7;
pub const CLOUD_CALL_HTTP_STREAM_OPEN: u32 = 8;
pub const CLOUD_CALL_HTTP_STREAM_CANCEL: u32 = 9;
pub const CLOUD_CALL_HTTP_STREAM_RESUME: u32 = 10;

/// One host call. Text fields are NUL-terminated UTF-8 or null. `headers` holds one
/// `name: value` pair on each line. Free with `affine_ios_cloud_call_free`.
#[repr(C)]
pub struct AffineCloudCall {
    pub id: u64,
    pub kind: u32,
    /// `KeychainOp` code for Keychain calls: 1 read, 2 write, 3 delete, 4 list.
    pub op: u32,
    pub connection: u64,
    pub service: *mut c_char,
    pub account: *mut c_char,
    pub method: *mut c_char,
    pub url: *mut c_char,
    pub headers: *mut c_char,
    pub body: *mut u8,
    pub body_len: usize,
    pub has_body: bool,
}

fn c_text(text: &str) -> *mut c_char {
    CString::new(text.replace('\0', ""))
        .map(CString::into_raw)
        .unwrap_or(core::ptr::null_mut())
}

fn header_lines(headers: &[(String, String)]) -> String {
    headers
        .iter()
        .filter(|(name, value)| !(name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n'])))
        .map(|(name, value)| format!("{name}: {value}\n"))
        .collect()
}

fn parse_header_lines(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

fn into_call(id: u64, kind: HostCallKind) -> AffineCloudCall {
    let mut call = AffineCloudCall {
        id,
        kind: 0,
        op: 0,
        connection: 0,
        service: core::ptr::null_mut(),
        account: core::ptr::null_mut(),
        method: core::ptr::null_mut(),
        url: core::ptr::null_mut(),
        headers: core::ptr::null_mut(),
        body: core::ptr::null_mut(),
        body_len: 0,
        has_body: false,
    };
    let body = match kind {
        HostCallKind::Keychain {
            op,
            service,
            account,
            data,
        } => {
            call.kind = CLOUD_CALL_KEYCHAIN;
            call.op = match op {
                KeychainOp::Read => 1,
                KeychainOp::Write => 2,
                KeychainOp::Delete => 3,
                KeychainOp::List => 4,
            };
            call.service = c_text(&service);
            call.account = c_text(&account);
            (op == KeychainOp::Write).then_some(data)
        }
        HostCallKind::Http {
            method,
            url,
            headers,
            body,
        } => {
            call.kind = CLOUD_CALL_HTTP;
            call.method = c_text(method);
            call.url = c_text(&url);
            call.headers = c_text(&header_lines(&headers));
            body
        }
        HostCallKind::HttpStreamOpen {
            stream,
            method,
            url,
            headers,
            body,
        } => {
            call.kind = CLOUD_CALL_HTTP_STREAM_OPEN;
            call.connection = stream;
            call.method = c_text(method);
            call.url = c_text(&url);
            call.headers = c_text(&header_lines(&headers));
            body
        }
        HostCallKind::HttpStreamCancel { stream } => {
            call.kind = CLOUD_CALL_HTTP_STREAM_CANCEL;
            call.connection = stream;
            None
        }
        HostCallKind::HttpStreamResume { stream } => {
            call.kind = CLOUD_CALL_HTTP_STREAM_RESUME;
            call.connection = stream;
            None
        }
        HostCallKind::WsOpen {
            connection,
            url,
            headers,
        } => {
            call.kind = CLOUD_CALL_WS_OPEN;
            call.connection = connection;
            call.url = c_text(&url);
            call.headers = c_text(&header_lines(&headers));
            None
        }
        HostCallKind::WsSendText { connection, text } => {
            call.kind = CLOUD_CALL_WS_TEXT;
            call.connection = connection;
            Some(text.into_bytes())
        }
        HostCallKind::WsSendBinary { connection, bytes } => {
            call.kind = CLOUD_CALL_WS_BINARY;
            call.connection = connection;
            Some(bytes)
        }
        HostCallKind::WsClose { connection } => {
            call.kind = CLOUD_CALL_WS_CLOSE;
            call.connection = connection;
            None
        }
        HostCallKind::Event(text) => {
            call.kind = CLOUD_CALL_EVENT;
            Some(text.into_bytes())
        }
    };
    if let Some(body) = body {
        call.has_body = true;
        call.body_len = body.len();
        call.body = Box::into_raw(body.into_boxed_slice()) as *mut u8;
    }
    call
}

unsafe fn runtime<'a>(handle: *const AffineCloudRuntime) -> Option<&'a CloudRuntime> {
    unsafe { handle.as_ref() }.map(|handle| &handle.runtime)
}

unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(ptr, len) }
}

unsafe fn origin(text: *const c_char) -> Option<CanonicalOrigin> {
    unsafe { c_str_opt(text) }.and_then(|text| CanonicalOrigin::parse(text).ok())
}

unsafe fn scope(origin_text: *const c_char, user_id: *const c_char) -> Option<AccountScope> {
    Some(AccountScope {
        origin: unsafe { origin(origin_text) }?,
        user_id: unsafe { c_str_opt(user_id) }
            .filter(|id| !id.is_empty())?
            .to_owned(),
    })
}

fn send(handle: Option<&CloudRuntime>, command: Option<CloudCommand>, now_ms: i64) -> bool {
    match (handle, command) {
        (Some(runtime), Some(command)) => runtime.send(command, now_ms),
        _ => false,
    }
}

/// Start the cloud runtime. `installation_id` is the `app.affine.pro.auth-installation-id`
/// value. Returns null when the worker thread cannot start.
///
/// # Safety
/// Both arguments must be null or valid NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_create(
    installation_id: *const c_char,
    device_name: *const c_char,
) -> *mut AffineCloudRuntime {
    let Some(installation_id) = (unsafe { c_str_opt(installation_id) }) else {
        return core::ptr::null_mut();
    };
    let config = CloudConfig {
        installation_id: installation_id.to_owned(),
        device_name: unsafe { c_str_opt(device_name) }.map(str::to_owned),
    };
    match CloudRuntime::start(config) {
        Ok(runtime) => Box::into_raw(Box::new(AffineCloudRuntime { runtime })),
        Err(_) => core::ptr::null_mut(),
    }
}

/// Stop the runtime. Pending calls fail and `affine_ios_cloud_next_call` returns null once
/// the queue is empty.
///
/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_close(handle: *const AffineCloudRuntime) {
    if let Some(runtime) = unsafe { runtime(handle) } {
        runtime.close();
    }
}

/// Free the runtime. Call it once, after `affine_ios_cloud_next_call` returned null.
///
/// # Safety
/// `handle` must be null or a handle from `affine_ios_cloud_create` that no thread uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_destroy(handle: *mut AffineCloudRuntime) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// Wait for the next host call. Returns null after `affine_ios_cloud_close`.
///
/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_next_call(
    handle: *const AffineCloudRuntime,
) -> *mut AffineCloudCall {
    let Some(runtime) = (unsafe { runtime(handle) }) else {
        return core::ptr::null_mut();
    };
    match runtime.host().next() {
        Some((id, kind)) => Box::into_raw(Box::new(into_call(id, kind))),
        None => core::ptr::null_mut(),
    }
}

/// # Safety
/// `call` must be null or a pointer from `affine_ios_cloud_next_call` that is freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_call_free(call: *mut AffineCloudCall) {
    if call.is_null() {
        return;
    }
    let call = unsafe { Box::from_raw(call) };
    for text in [
        call.service,
        call.account,
        call.method,
        call.url,
        call.headers,
    ] {
        if !text.is_null() {
            drop(unsafe { CString::from_raw(text) });
        }
    }
    if !call.body.is_null() {
        let slice = core::ptr::slice_from_raw_parts_mut(call.body, call.body_len);
        drop(unsafe { Box::from_raw(slice) });
    }
}

/// Answer call `id` with a Keychain `OSStatus` or an HTTP status. A negative HTTP status
/// reports a transport failure.
///
/// # Safety
/// `handle` must be null or live; `headers` null or NUL-terminated UTF-8; `body` null or
/// readable for `body_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_complete(
    handle: *const AffineCloudRuntime,
    id: u64,
    status: i64,
    headers: *const c_char,
    body: *const u8,
    body_len: usize,
) -> bool {
    let Some(runtime) = (unsafe { runtime(handle) }) else {
        return false;
    };
    let reply = HostReply {
        status,
        headers: unsafe { c_str_opt(headers) }
            .map(parse_header_lines)
            .unwrap_or_default(),
        body: unsafe { bytes(body, body_len) }.to_vec(),
    };
    runtime.host().complete(id, reply)
}

/// Report the HTTP status and response headers of a streamed request. Returns `false` if the
/// stream was already cancelled or failed.
///
/// # Safety
/// `handle` must be null or live; `headers` null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_stream_head(
    handle: *const AffineCloudRuntime,
    stream: u64,
    status: i64,
    headers: *const c_char,
) -> bool {
    let Some(runtime) = (unsafe { runtime(handle) }) else {
        return false;
    };
    let headers = unsafe { c_str_opt(headers) }
        .map(parse_header_lines)
        .unwrap_or_default();
    runtime.host().stream_head(stream, status, headers)
}

/// Deliver one body chunk of a streamed request. Returns `0` to continue, `1` to pause reading,
/// or `-1` when the stream was cancelled.
///
/// # Safety
/// `handle` must be null or live; `data` null or readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_stream_chunk(
    handle: *const AffineCloudRuntime,
    stream: u64,
    data: *const u8,
    len: usize,
) -> i32 {
    let Some(runtime) = (unsafe { runtime(handle) }) else {
        return super::cloud::STREAM_FLOW_CANCELLED;
    };
    if len > MAX_BODY_BYTES {
        runtime.host().stream_end(stream, false);
        return super::cloud::STREAM_FLOW_CANCELLED;
    }
    let chunk = unsafe { bytes(data, len) }.to_vec();
    runtime.host().stream_chunk(stream, chunk)
}

/// End a streamed request (`ok == true` on clean EOF, `false` on transport error).
///
/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_stream_end(
    handle: *const AffineCloudRuntime,
    stream: u64,
    ok: bool,
) -> bool {
    let Some(runtime) = (unsafe { runtime(handle) }) else {
        return false;
    };
    runtime.host().stream_end(stream, ok)
}

/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_restore(
    handle: *const AffineCloudRuntime,
    now_ms: i64,
) -> bool {
    send(
        unsafe { runtime(handle) },
        Some(CloudCommand::Restore),
        now_ms,
    )
}

/// Start OAuth with `provider` (`Google`, `GitHub`, `OIDC`, or `Apple`). The runtime answers
/// with an `authorize` event, or `appleAuthorize` for Apple.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_start_oauth(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    provider: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { origin(origin_text) }
        .zip(unsafe { c_str_opt(provider) })
        .map(|(origin, provider)| CloudCommand::StartOAuth {
            origin,
            provider: provider.to_owned(),
        });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Run a sign-in sheet action: 1 email, 2 password, 3 code, 4 send a code, 5 send a magic
/// link, 6 cancel. `text` carries the email, password, or code.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_sign_in(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    action: u32,
    text: *const c_char,
    now_ms: i64,
) -> bool {
    let text = unsafe { c_str_opt(text) }.map(str::to_owned);
    let action = match (action, text) {
        (1, Some(text)) => Some(SignInAction::Email(text)),
        (2, Some(text)) => Some(SignInAction::Password(text)),
        (3, Some(text)) => Some(SignInAction::Code(text)),
        (4, _) => Some(SignInAction::RequestCode),
        (5, _) => Some(SignInAction::RequestMagicLink),
        (6, _) => Some(SignInAction::Cancel),
        _ => None,
    };
    let command = unsafe { origin(origin_text) }
        .zip(action)
        .map(|(origin, action)| CloudCommand::SignIn { origin, action });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Pass an `affine://authentication` URL to the sign-in flow. Returns `false` for any other
/// URL, which the caller handles itself. The caller never logs the URL.
///
/// # Safety
/// `handle` must be null or live; `url` null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_open_url(
    handle: *const AffineCloudRuntime,
    url: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { c_str_opt(url) }
        .filter(|url| super::cloud::is_auth_callback(url))
        .map(|url| CloudCommand::OpenUrl(url.to_owned()));
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Pass the authorization code of a Sign in with Apple sheet that `appleAuthorize` opened.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_apple_credential(
    handle: *const AffineCloudRuntime,
    code: *const c_char,
    state: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { c_str_opt(code) }
        .filter(|code| !code.is_empty())
        .zip(unsafe { c_str_opt(state) })
        .map(|(code, state)| CloudCommand::AppleCredential {
            code: code.to_owned(),
            state: state.to_owned(),
        });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Refresh the session of an account after a request answered `401`.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_refresh(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    user_id: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { scope(origin_text, user_id) }.map(CloudCommand::Refresh);
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// The sign-out choice of a C ABI code: 0 none, 1 wait until synced, 2 save a local copy,
/// 3 discard the unsynced changes.
pub(crate) fn sign_out_choice(code: u32) -> Option<Option<SignOutChoice>> {
    match code {
        0 => Some(None),
        1 => Some(Some(SignOutChoice::WaitUntilSynced)),
        2 => Some(Some(SignOutChoice::SaveLocalCopyThenSignOut)),
        3 => Some(Some(SignOutChoice::DiscardUnsyncedAndSignOut)),
        _ => None,
    }
}

/// Sign out of an account. The runtime answers with `signOut` events (`blocked`,
/// `waitingForSync`, `savingLocalCopy`, or `signedOut`).
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_sign_out(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    user_id: *const c_char,
    pending_unsynced: u64,
    choice: u32,
    now_ms: i64,
) -> bool {
    let command = unsafe { scope(origin_text, user_id) }
        .zip(sign_out_choice(choice))
        .map(|(scope, choice)| CloudCommand::SignOut {
            scope,
            pending_unsynced: usize::try_from(pending_unsynced).unwrap_or(usize::MAX),
            choice,
        });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Finish a sign-out after the host stored the local copy that `saveLocalCopy` asked for.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_complete_local_copy_sign_out(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    user_id: *const c_char,
    now_ms: i64,
) -> bool {
    let command =
        unsafe { scope(origin_text, user_id) }.map(CloudCommand::CompleteLocalCopySignOut);
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Open the sync socket of a cloud workspace.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_connect_workspace(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    user_id: *const c_char,
    workspace_id: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { scope(origin_text, user_id) }
        .zip(unsafe { c_str_opt(workspace_id) }.filter(|id| !id.is_empty()))
        .map(|(scope, workspace_id)| CloudCommand::ConnectWorkspace {
            scope,
            workspace_id: workspace_id.to_owned(),
        });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Close the sync socket of one workspace of one account.
///
/// # Safety
/// `handle` must be null or live; text arguments null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_disconnect_workspace(
    handle: *const AffineCloudRuntime,
    origin_text: *const c_char,
    user_id: *const c_char,
    workspace_id: *const c_char,
    now_ms: i64,
) -> bool {
    let command = unsafe { scope(origin_text, user_id) }
        .zip(unsafe { c_str_opt(workspace_id) }.filter(|id| !id.is_empty()))
        .map(|(scope, workspace_id)| CloudCommand::DisconnectWorkspace {
            scope,
            workspace_id: workspace_id.to_owned(),
        });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// The current sign-in attempt, or `0` for a null handle. The host opens the sheet of an
/// `authorize` or `appleAuthorize` event only while its `attempt` is still this one.
///
/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_auth_attempt(handle: *const AffineCloudRuntime) -> u64 {
    unsafe { runtime(handle) }.map_or(0, CloudRuntime::current_auth_attempt)
}

/// Advance the timers of the connected workspaces. The host calls it about once a second
/// while the last `syncPeers` event reported a nonzero count.
///
/// # Safety
/// `handle` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_tick(
    handle: *const AffineCloudRuntime,
    now_ms: i64,
) -> bool {
    send(unsafe { runtime(handle) }, Some(CloudCommand::Tick), now_ms)
}

/// Report a socket event: 1 opened, 2 text frame, 3 binary frame, 4 closed (`bytes` holds
/// the reason).
///
/// # Safety
/// `handle` must be null or live; `bytes` null or readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_cloud_socket_event(
    handle: *const AffineCloudRuntime,
    connection: u64,
    kind: u32,
    data: *const u8,
    len: usize,
    now_ms: i64,
) -> bool {
    let data = unsafe { bytes(data, len) };
    let frame = match kind {
        1 => Some(WsFrame::Opened),
        2 => String::from_utf8(data.to_vec()).ok().map(WsFrame::Text),
        3 => Some(WsFrame::Binary(data.to_vec())),
        4 => Some(WsFrame::Closed(String::from_utf8_lossy(data).into_owned())),
        _ => None,
    };
    let command = frame.map(|frame| CloudCommand::Socket { connection, frame });
    send(unsafe { runtime(handle) }, command, now_ms)
}

/// Update mobile background image prefetch network metering from iOS `NWPathMonitor`.
///
/// # Safety
/// `host` may be null or a live host handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_network_unmetered(
    host: *mut super::ffi::AffineIosHost,
    unmetered: bool,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let metering = if unmetered {
        affine_client::space_sync::NetworkMetering::Unmetered
    } else {
        affine_client::space_sync::NetworkMetering::Metered
    };
    if affine_mobile::workspace_bridge::set_mobile_network_metering_for_epoch(
        host.network_host_epoch,
        metering,
    ) {
        host.state.request_frame();
        if let Some(editor) = host.editor.borrow_mut().as_mut() {
            editor.request_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};

    use super::*;

    #[test]
    fn c_abi_cloud_calls_round_trip_and_close_ends_the_loop() {
        let _guard = crate::cloud::active_cloud_test_guard();
        let installation = CString::new("6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d").expect("id");
        let handle = unsafe { affine_ios_cloud_create(installation.as_ptr(), core::ptr::null()) };
        assert!(!handle.is_null());
        assert!(unsafe { affine_ios_cloud_restore(handle, 1) });

        // Restore lists the legacy Keychain service first.
        let call = unsafe { affine_ios_cloud_next_call(handle) };
        let (id, kind, op, service) = unsafe {
            let call = &*call;
            (
                call.id,
                call.kind,
                call.op,
                CStr::from_ptr(call.service)
                    .to_str()
                    .expect("utf8")
                    .to_owned(),
            )
        };
        unsafe { affine_ios_cloud_call_free(call) };
        assert_eq!(
            (kind, op, service.as_str()),
            (CLOUD_CALL_KEYCHAIN, 4, "app.affine.pro.auth-token")
        );
        assert!(unsafe {
            affine_ios_cloud_complete(handle, id, -25300, core::ptr::null(), core::ptr::null(), 0)
        });
        assert!(
            !unsafe {
                affine_ios_cloud_complete(handle, id, 0, core::ptr::null(), core::ptr::null(), 0)
            },
            "a call takes one answer"
        );

        let call = unsafe { affine_ios_cloud_next_call(handle) };
        let (id, service) = unsafe {
            (
                (*call).id,
                CStr::from_ptr((*call).service)
                    .to_str()
                    .expect("utf8")
                    .to_owned(),
            )
        };
        unsafe { affine_ios_cloud_call_free(call) };
        assert_eq!(service, "app.affine.pro.credential-vault");
        assert!(unsafe {
            affine_ios_cloud_complete(handle, id, -25300, core::ptr::null(), core::ptr::null(), 0)
        });

        let other = CString::new("affine://share-inbox").expect("url");
        assert!(!unsafe { affine_ios_cloud_open_url(handle, other.as_ptr(), 2) });
        assert!(!unsafe {
            affine_ios_cloud_sign_in(handle, other.as_ptr(), 1, core::ptr::null(), 2)
        });
        assert_eq!(
            parse_header_lines(&header_lines(&[
                ("a".into(), "1".into()),
                ("bad\n".into(), "x".into()),
                ("b".into(), "x: y".into()),
            ])),
            vec![("a".into(), "1".into()), ("b".into(), "x: y".into())]
        );

        assert_eq!(
            unsafe {
                affine_ios_cloud_stream_chunk(handle, 99, core::ptr::null(), MAX_BODY_BYTES + 1)
            },
            crate::cloud::STREAM_FLOW_CANCELLED,
            "oversized stream chunk is rejected before reading data"
        );

        unsafe { affine_ios_cloud_close(handle) };
        loop {
            let call = unsafe { affine_ios_cloud_next_call(handle) };
            if call.is_null() {
                break;
            }
            unsafe { affine_ios_cloud_call_free(call) };
        }
        unsafe { affine_ios_cloud_destroy(handle) };
    }
}

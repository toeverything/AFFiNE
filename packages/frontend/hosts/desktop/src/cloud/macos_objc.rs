//! The Objective-C runtime calls of the `NSURLSession` transports.
//!
//! One process-wide `NSURLSession` carries every HTTP request and WebSocket of the native
//! cloud. It keeps no cookies and no cache, and its delegate refuses every redirect, so a
//! bearer token never goes to another origin. Each task has an entry in [`TASKS`], keyed by its
//! task identifier. The delegate and the completion blocks find the task there; the blocks
//! carry only that identifier, so no block holds a task, a channel, or itself.
//!
//! A close frame of the server ends the socket only after the frames before it: the receive
//! after the last frame fails, and the socket reports its close then.
//!
//! No Rust panic leaves a delegate method or a block: each one runs in `catch_unwind`. The
//! calls give Foundation only values that it accepts (valid strings, ws and wss URLs for
//! WebSocket tasks), so Foundation raises no exception.

use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use affine_compat_v027::http::RawHttpResponse;
use futures::channel::{mpsc::UnboundedSender, oneshot};

use super::{
    plain::{RESPONSE_LIMIT, too_large},
    transport::{ByteHttpError, ChunkQueue, Flow, SocketEvent},
};

pub(super) type Id = *mut c_void;
type Sel = *const c_void;
pub(super) type Imp = unsafe extern "C" fn();

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_allocateClassPair(superclass: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, name: Sel, imp: Imp, types: *const c_char) -> bool;
    fn objc_retain(object: Id) -> Id;
    fn objc_release(object: Id);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

#[link(name = "System")]
unsafe extern "C" {
    static _NSConcreteStackBlock: [*const c_void; 32];
}

/// Send `$selector` (a string literal) to `$receiver` with typed arguments and result.
macro_rules! msg {
    ($receiver:expr, $selector:literal $(, $arg:expr => $ty:ty)* ; $ret:ty) => {{
        let send = std::mem::transmute::<
            super::macos_objc::Imp,
            unsafe extern "C" fn(super::macos_objc::Id, *const std::ffi::c_void $(, $ty)*) -> $ret,
        >(super::macos_objc::msg_send_fn());
        send($receiver, super::macos_objc::sel(concat!($selector, "\0")) $(, $arg)*)
    }};
}
pub(super) use msg;

pub(super) fn msg_send_fn() -> Imp {
    objc_msgSend
}

/// The selector of a NUL-terminated name.
pub(super) fn sel(name: &'static str) -> Sel {
    // SAFETY: the name is a NUL-terminated literal.
    unsafe { sel_registerName(name.as_ptr().cast()) }
}

pub(super) fn class(name: &'static str) -> Id {
    // SAFETY: the name is a NUL-terminated literal.
    unsafe { objc_getClass(name.as_ptr().cast()) }
}

/// An object that this code owns one reference of.
pub(super) struct Owned(Id);

// SAFETY: the objects kept here (tasks, the session, requests) are thread-safe Foundation
// objects, and retain and release are atomic.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Owned {
    /// Take the reference of a `+1` result (`alloc`/`init`, `new`, `copy`).
    pub(super) unsafe fn from_owned(object: Id) -> Option<Self> {
        (!object.is_null()).then_some(Self(object))
    }

    /// Retain an autoreleased or borrowed object.
    pub(super) unsafe fn retain(object: Id) -> Option<Self> {
        // SAFETY: the caller passes a live object or nil.
        (!object.is_null()).then(|| Self(unsafe { objc_retain(object) }))
    }

    pub(super) fn id(&self) -> Id {
        self.0
    }
}

impl Clone for Owned {
    fn clone(&self) -> Self {
        // SAFETY: `self` holds a live object.
        Self(unsafe { objc_retain(self.0) })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: `self` holds one reference.
        unsafe { objc_release(self.0) }
    }
}

/// Run `body` in an autorelease pool, so the autoreleased objects of a call on a runtime
/// thread go when the call ends.
pub(super) fn autoreleased<T>(body: impl FnOnce() -> T) -> T {
    struct Pool(*mut c_void);
    impl Drop for Pool {
        fn drop(&mut self) {
            // SAFETY: the pool came from `objc_autoreleasePoolPush` on this thread.
            unsafe { objc_autoreleasePoolPop(self.0) }
        }
    }
    // SAFETY: a pool push has no precondition.
    let _pool = Pool(unsafe { objc_autoreleasePoolPush() });
    body()
}

/// An `NSString` of `text`.
pub(super) fn ns_string(text: &str) -> Option<Owned> {
    // SAFETY: the bytes are valid UTF-8 (`NSUTF8StringEncoding` is 4) and outlive the call.
    unsafe {
        let string: Id = msg![class("NSString\0"), "alloc"; Id];
        let string: Id = msg![
            string,
            "initWithBytes:length:encoding:",
            text.as_ptr() => *const u8,
            text.len() => usize,
            4usize => usize;
            Id
        ];
        Owned::from_owned(string)
    }
}

/// The text of an `NSString`, or `None` for nil.
pub(super) unsafe fn rust_string(string: Id) -> Option<String> {
    if string.is_null() {
        return None;
    }
    // SAFETY: `string` is an `NSString`; its UTF-8 data (`NSUTF8StringEncoding` is 4) keeps
    // every character, U+0000 too, and lives in the current pool.
    unsafe {
        let data: Id = msg![string, "dataUsingEncoding:", 4usize => usize; Id];
        (!data.is_null()).then(|| String::from_utf8_lossy(&rust_bytes(data)).into_owned())
    }
}

/// An `NSData` copy of `bytes`.
pub(super) fn ns_data(bytes: &[u8]) -> Option<Owned> {
    // SAFETY: the bytes outlive the call, which copies them.
    unsafe {
        let data: Id = msg![class("NSData\0"), "alloc"; Id];
        let data: Id = msg![
            data,
            "initWithBytes:length:",
            bytes.as_ptr() => *const u8,
            bytes.len() => usize;
            Id
        ];
        Owned::from_owned(data)
    }
}

/// The bytes of an `NSData`.
pub(super) unsafe fn rust_bytes(data: Id) -> Vec<u8> {
    if data.is_null() {
        return Vec::new();
    }
    // SAFETY: `data` is an `NSData`; `bytes` points at `length` bytes while it lives.
    unsafe {
        let length: usize = msg![data, "length"; usize];
        let bytes: *const u8 = msg![data, "bytes"; *const u8];
        if length == 0 || bytes.is_null() {
            return Vec::new();
        }
        std::slice::from_raw_parts(bytes, length).to_vec()
    }
}

#[repr(C)]
struct BlockDescriptor {
    reserved: usize,
    size: usize,
}

/// A block literal that captures one task identifier. It has no copy or dispose helper: the
/// copy that Foundation keeps copies the identifier byte for byte.
#[repr(C)]
pub(super) struct TaskBlock {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: Imp,
    descriptor: *const BlockDescriptor,
    pub(super) task: u64,
}

static TASK_BLOCK: BlockDescriptor = BlockDescriptor {
    reserved: 0,
    size: size_of::<TaskBlock>(),
};

impl TaskBlock {
    /// A stack block that calls `invoke` with itself first. Pass it by address to a call that
    /// copies it.
    pub(super) fn new(invoke: Imp, task: u64) -> Self {
        Self {
            // Only the address of the class is taken.
            isa: (&raw const _NSConcreteStackBlock).cast(),
            flags: 0,
            reserved: 0,
            invoke,
            descriptor: &TASK_BLOCK,
            task,
        }
    }
}

/// What the delegate keeps for one running task.
pub(super) enum Entry {
    Http {
        task: Owned,
        body: Vec<u8>,
        done: oneshot::Sender<Result<RawHttpResponse, ByteHttpError>>,
    },
    Socket {
        task: Owned,
        events: UnboundedSender<SocketEvent>,
    },
    /// A data task whose body goes to `body` as it arrives. `head` takes the status and the
    /// headers once.
    Stream {
        task: Owned,
        head: Option<oneshot::Sender<Result<Head, ByteHttpError>>>,
        body: Arc<ChunkQueue>,
    },
}

/// The status and the headers (with lowercase names) of a response.
pub(super) type Head = (u16, Vec<(String, String)>);

impl Entry {
    pub(super) fn task(&self) -> &Owned {
        match self {
            Self::Http { task, .. } | Self::Socket { task, .. } | Self::Stream { task, .. } => task,
        }
    }
}

/// The running tasks of the session, by task identifier.
pub(super) static TASKS: Mutex<Option<HashMap<u64, Entry>>> = Mutex::new(None);

pub(super) fn tasks() -> MutexGuard<'static, Option<HashMap<u64, Entry>>> {
    TASKS.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn insert_task(id: u64, entry: Entry) {
    tasks().get_or_insert_with(HashMap::new).insert(id, entry);
}

pub(super) fn remove_task(id: u64) -> Option<Entry> {
    tasks().as_mut()?.remove(&id)
}

pub(super) unsafe fn task_id(task: Id) -> u64 {
    // SAFETY: `task` is an `NSURLSessionTask`.
    unsafe { msg![task, "taskIdentifier"; usize] as u64 }
}

/// Run a delegate method or a block body without letting a panic cross into Foundation.
pub(super) fn guarded(body: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(|| autoreleased(body)));
}

/// The process-wide session.
pub(super) fn session() -> Option<Id> {
    static SESSION: OnceLock<Option<Owned>> = OnceLock::new();
    SESSION.get_or_init(make_session).as_ref().map(Owned::id)
}

fn make_session() -> Option<Owned> {
    autoreleased(|| {
        // SAFETY: each call follows the Foundation signature of its selector, and every object
        // argument is live or nil where nil is allowed.
        unsafe {
            let config: Id = msg![
                class("NSURLSessionConfiguration\0"),
                "ephemeralSessionConfiguration";
                Id
            ];
            if config.is_null() {
                return None;
            }
            let nil: Id = std::ptr::null_mut();
            msg![config, "setHTTPCookieStorage:", nil => Id; ()];
            msg![config, "setHTTPShouldSetCookies:", false => bool; ()];
            // `NSHTTPCookieAcceptPolicyNever`.
            msg![config, "setHTTPCookieAcceptPolicy:", 1usize => usize; ()];
            msg![config, "setURLCache:", nil => Id; ()];
            // `NSURLRequestReloadIgnoringLocalCacheData`.
            msg![config, "setRequestCachePolicy:", 1usize => usize; ()];
            msg![config, "setTimeoutIntervalForRequest:", REQUEST_TIMEOUT_S => f64; ()];
            let delegate = Owned::from_owned(msg![delegate_class()?, "new"; Id])?;
            let session: Id = msg![
                class("NSURLSession\0"),
                "sessionWithConfiguration:delegate:delegateQueue:",
                config => Id,
                delegate.id() => Id,
                nil => Id;
                Id
            ];
            // The session keeps its delegate for as long as the process runs.
            Owned::retain(session)
        }
    })
}

/// A request or a socket that receives nothing for this long fails.
const REQUEST_TIMEOUT_S: f64 = 60.0;

fn delegate_class() -> Option<Id> {
    // SAFETY: the class is made once, and each method has the type encoding of its signature.
    unsafe {
        let class = objc_allocateClassPair(
            class("NSObject\0"),
            c"AFFiNEDesktopURLSessionDelegate".as_ptr(),
            0,
        );
        if class.is_null() {
            return None;
        }
        let methods: [(&'static str, Imp, &CStr); 5] = [
            (
                "URLSession:dataTask:didReceiveResponse:completionHandler:\0",
                std::mem::transmute::<unsafe extern "C" fn(Id, Sel, Id, Id, Id, Id), Imp>(
                    did_receive_response,
                ),
                c"v@:@@@@?",
            ),
            (
                "URLSession:dataTask:didReceiveData:\0",
                std::mem::transmute::<unsafe extern "C" fn(Id, Sel, Id, Id, Id), Imp>(
                    did_receive_data,
                ),
                c"v@:@@@",
            ),
            (
                "URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:\0",
                std::mem::transmute::<unsafe extern "C" fn(Id, Sel, Id, Id, Id, Id, Id), Imp>(
                    will_redirect,
                ),
                c"v@:@@@@@?",
            ),
            (
                "URLSession:task:didCompleteWithError:\0",
                std::mem::transmute::<unsafe extern "C" fn(Id, Sel, Id, Id, Id), Imp>(did_complete),
                c"v@:@@@",
            ),
            (
                "URLSession:webSocketTask:didOpenWithProtocol:\0",
                std::mem::transmute::<unsafe extern "C" fn(Id, Sel, Id, Id, Id), Imp>(did_open),
                c"v@:@@@",
            ),
        ];
        for (name, imp, types) in methods {
            if !class_addMethod(class, sel(name), imp, types.as_ptr()) {
                return None;
            }
        }
        objc_registerClassPair(class);
        Some(class)
    }
}

/// Call the completion handler of a delegate method with one integer argument.
///
/// # Safety
///
/// `handler` is nil or a block that takes one argument of the size of `isize`.
unsafe fn call_handler(handler: Id, argument: isize) {
    if handler.is_null() {
        return;
    }
    // SAFETY: the invoke function of a block follows its header (isa, flags, reserved).
    unsafe {
        let invoke = *handler
            .cast::<u8>()
            .add(16)
            .cast::<unsafe extern "C" fn(Id, isize)>();
        invoke(handler, argument);
    }
}

/// Give a streamed task its status and headers, and take the body. A complete response that
/// declares a body larger than [`RESPONSE_LIMIT`] fails before its body comes.
unsafe extern "C" fn did_receive_response(
    _: Id,
    _: Sel,
    _: Id,
    task: Id,
    response: Id,
    handler: Id,
) {
    // `NSURLSessionResponseAllow`. The handler runs also after a panic, so the task goes on.
    let mut disposition = 1;
    guarded(|| {
        // SAFETY: Foundation passes a live task and its response.
        let (id, declared) = unsafe { (task_id(task), declared_body(task, response)) };
        let mut all = tasks();
        match all.as_mut().and_then(|all| all.get_mut(&id)) {
            Some(Entry::Stream { head, .. }) => {
                if let Some(head) = head.take() {
                    // SAFETY: the task has its response now.
                    let _ = head.send(unsafe { response_head(task) });
                }
            }
            Some(Entry::Http { .. }) if declared > RESPONSE_LIMIT => {
                drop(all);
                refuse_large(id);
                // `NSURLSessionResponseCancel` cancels the task.
                disposition = 0;
            }
            _ => {}
        }
    });
    // SAFETY: the handler takes an `NSURLSessionResponseDisposition`.
    unsafe { call_handler(handler, disposition) };
}

/// The body length that `response` declares: 0 for a `HEAD` request or an unknown length.
///
/// # Safety
///
/// `task` is a live data task, and `response` is its live response.
unsafe fn declared_body(task: Id, response: Id) -> usize {
    // SAFETY: the caller passes live objects. `expectedContentLength` is -1 for an unknown
    // length.
    unsafe {
        let request: Id = msg![task, "originalRequest"; Id];
        if !request.is_null()
            && rust_string(msg![request, "HTTPMethod"; Id]).as_deref() == Some("HEAD")
        {
            return 0;
        }
        usize::try_from(msg![response, "expectedContentLength"; i64]).unwrap_or(0)
    }
}

/// Fail the complete response of task `id`, because its body is larger than
/// [`RESPONSE_LIMIT`].
fn refuse_large(id: u64) {
    if let Some(Entry::Http { done, .. }) = remove_task(id) {
        let _ = done.send(Err(too_large()));
    }
}

unsafe extern "C" fn did_receive_data(_: Id, _: Sel, _: Id, task: Id, data: Id) {
    guarded(|| {
        // SAFETY: Foundation passes a live task and data.
        let (id, length) = unsafe { (task_id(task), msg![data, "length"; usize]) };
        let mut all = tasks();
        match all.as_mut().and_then(|all| all.get_mut(&id)) {
            Some(Entry::Http { body, .. })
                if body.len().saturating_add(length) > RESPONSE_LIMIT =>
            {
                drop(all);
                refuse_large(id);
                // SAFETY: the task is live; a cancel stops the transfer of the body.
                unsafe { msg![task, "cancel"; ()] };
            }
            // SAFETY: `data` is a live `NSData`.
            Some(Entry::Http { body, .. }) => body.extend_from_slice(&unsafe { rust_bytes(data) }),
            // The push and the suspend hold the task table lock (`macos_http::StreamBody`).
            Some(Entry::Stream { body, task, .. }) => {
                // SAFETY: `data` is a live `NSData`.
                if body.push(unsafe { rust_bytes(data) }) == Flow::Pause {
                    // SAFETY: the task is live; a suspended task reads nothing more from
                    // its connection until it resumes.
                    unsafe { msg![task.id(), "suspend"; ()] };
                }
            }
            _ => {}
        }
    });
}

/// Refuse every redirect: the task completes with the redirect response.
unsafe extern "C" fn will_redirect(_: Id, _: Sel, _: Id, _: Id, _: Id, _: Id, handler: Id) {
    // SAFETY: `handler` takes one `NSURLRequest`, which is pointer-sized; nil refuses.
    guarded(|| unsafe { call_handler(handler, 0) });
}

unsafe extern "C" fn did_complete(_: Id, _: Sel, _: Id, task: Id, error: Id) {
    guarded(|| {
        // SAFETY: Foundation passes a live task.
        let id = unsafe { task_id(task) };
        match remove_task(id) {
            Some(Entry::Http { body, done, .. }) => {
                let response = if error.is_null() {
                    // SAFETY: a completed data task has its response, or nil.
                    unsafe { http_response(task, body) }
                } else {
                    Err(ByteHttpError::Network)
                };
                let _ = done.send(response);
            }
            Some(Entry::Stream { head, body, .. }) => {
                if let Some(head) = head {
                    let response = if error.is_null() {
                        // SAFETY: a completed data task has its response, or nil.
                        unsafe { response_head(task) }
                    } else {
                        Err(ByteHttpError::Network)
                    };
                    let _ = head.send(response);
                }
                body.finish(if error.is_null() {
                    Ok(())
                } else {
                    Err(ByteHttpError::Network)
                });
            }
            Some(Entry::Socket { events, .. }) => {
                let reason = if error.is_null() {
                    "closed by server"
                } else {
                    "connection lost"
                };
                let _ = events.unbounded_send(SocketEvent::Closed(reason.into()));
            }
            None => {}
        }
    });
}

unsafe extern "C" fn did_open(_: Id, _: Sel, _: Id, task: Id, _: Id) {
    guarded(|| {
        // SAFETY: Foundation passes a live task.
        let id = unsafe { task_id(task) };
        if let Some(Entry::Socket { events, .. }) = tasks().as_ref().and_then(|all| all.get(&id)) {
            let _ = events.unbounded_send(SocketEvent::Opened);
        }
    });
}

/// The status, the headers (with lowercase names), and the body of a completed data task.
unsafe fn http_response(task: Id, body: Vec<u8>) -> Result<RawHttpResponse, ByteHttpError> {
    // SAFETY: the caller passes a completed data task.
    let (status, headers) = unsafe { response_head(task) }?;
    Ok(RawHttpResponse {
        status,
        headers,
        body,
    })
}

/// The status and the headers of a data task that has its response.
unsafe fn response_head(task: Id) -> Result<Head, ByteHttpError> {
    // SAFETY: `task` is an `NSURLSessionDataTask` with its response; the response is an
    // `NSHTTPURLResponse` for an HTTP URL, and the header dictionary maps strings to strings.
    unsafe {
        let response: Id = msg![task, "response"; Id];
        if response.is_null()
            || !msg![response, "isKindOfClass:", class("NSHTTPURLResponse\0") => Id; bool]
        {
            return Err(ByteHttpError::Network);
        }
        let status: isize = msg![response, "statusCode"; isize];
        let fields: Id = msg![response, "allHeaderFields"; Id];
        let keys: Id = msg![fields, "allKeys"; Id];
        let count: usize = msg![keys, "count"; usize];
        let mut headers = Vec::with_capacity(count);
        for index in 0..count {
            let key: Id = msg![keys, "objectAtIndex:", index => usize; Id];
            let value: Id = msg![fields, "objectForKey:", key => Id; Id];
            if let (Some(name), Some(value)) = (rust_string(key), rust_string(value)) {
                headers.push((name.to_ascii_lowercase(), value));
            }
        }
        let status = u16::try_from(status).map_err(|_| ByteHttpError::Network)?;
        Ok((status, headers))
    }
}

/// An `NSMutableURLRequest` of `url` with `headers`, or `None` for a URL that Foundation
/// does not parse.
pub(super) fn url_request(url: &str, headers: &[(String, String)]) -> Option<Owned> {
    // SAFETY: each call follows the Foundation signature of its selector with live objects.
    unsafe {
        let ns_url: Id = msg![class("NSURL\0"), "URLWithString:", ns_string(url)?.id() => Id; Id];
        if ns_url.is_null() {
            return None;
        }
        let request = Owned::retain(msg![
            class("NSMutableURLRequest\0"),
            "requestWithURL:",
            ns_url => Id;
            Id
        ])?;
        for (name, value) in headers {
            let (name, value) = (ns_string(name)?, ns_string(value)?);
            msg![
                request.id(),
                "setValue:forHTTPHeaderField:",
                value.id() => Id,
                name.id() => Id;
                ()
            ];
        }
        Some(request)
    }
}

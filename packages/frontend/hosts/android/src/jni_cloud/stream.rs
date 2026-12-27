#![allow(unsafe_code)]

//! JNI byte-array helpers and streaming HTTP exports for `CloudHostBridge`.

use core::ffi::c_void;

use crate::{
    cloud::HostReply,
    jni_bridge::{
        JBoolean, JClass, JInt, JLong, JObject, JSize, JString, JniEnvPtr, read_jstring_utf8,
    },
    jni_islands::{read_jbyte_array_bounded, read_jbyte_array_prefix_bounded},
};

use super::{MAX_BODY_BYTES, handle, parse_header_lines};

const JNI_NEW_BYTE_ARRAY_INDEX: usize = 176;
const JNI_SET_BYTE_ARRAY_REGION_INDEX: usize = 208;
pub(super) const JNI_EXCEPTION_CHECK_INDEX: usize = 228;

type NewByteArrayFn = unsafe extern "C" fn(JniEnvPtr, JSize) -> JObject;
type SetByteArrayRegionFn = unsafe extern "C" fn(JniEnvPtr, JObject, JSize, JSize, *const i8);
type ExceptionCheckFn = unsafe extern "C" fn(JniEnvPtr) -> JBoolean;

/// # Safety
/// `env` must be null or a valid `JNIEnv*`.
pub(super) unsafe fn new_jbyte_array(env: JniEnvPtr, bytes: &[u8]) -> JObject {
    let Ok(len) = JSize::try_from(bytes.len()) else {
        return core::ptr::null_mut();
    };
    if env.is_null() {
        return core::ptr::null_mut();
    }
    let vtable = unsafe { *(env as *const *const *const c_void) };
    if vtable.is_null() {
        return core::ptr::null_mut();
    }
    let new_ptr = unsafe { *vtable.add(JNI_NEW_BYTE_ARRAY_INDEX) };
    let set_ptr = unsafe { *vtable.add(JNI_SET_BYTE_ARRAY_REGION_INDEX) };
    let exc_ptr = unsafe { *vtable.add(JNI_EXCEPTION_CHECK_INDEX) };
    if new_ptr.is_null() || set_ptr.is_null() || exc_ptr.is_null() {
        return core::ptr::null_mut();
    }
    let new_array: NewByteArrayFn = unsafe { core::mem::transmute(new_ptr) };
    let set_region: SetByteArrayRegionFn = unsafe { core::mem::transmute(set_ptr) };
    let exception_check: ExceptionCheckFn = unsafe { core::mem::transmute(exc_ptr) };
    let array = unsafe { new_array(env, len) };
    if array.is_null() || unsafe { exception_check(env) } != 0 {
        return core::ptr::null_mut();
    }
    unsafe { set_region(env, array, 0, len, bytes.as_ptr() as *const i8) };
    if unsafe { exception_check(env) } != 0 {
        return core::ptr::null_mut();
    }
    array
}

pub(super) unsafe fn text(env: JniEnvPtr, value: JString) -> Option<String> {
    if value.is_null() {
        return None;
    }
    unsafe { read_jstring_utf8(env, value) }
}

pub(super) unsafe fn body(env: JniEnvPtr, value: JObject) -> Option<Vec<u8>> {
    unsafe { read_jbyte_array_bounded(env, value, MAX_BODY_BYTES) }
}

pub(super) unsafe fn body_prefix(env: JniEnvPtr, value: JObject, length: JInt) -> Option<Vec<u8>> {
    unsafe { read_jbyte_array_prefix_bounded(env, value, length, MAX_BODY_BYTES) }
}

pub(super) unsafe fn host_reply(
    env: JniEnvPtr,
    status: JLong,
    headers: JString,
    response: JObject,
) -> HostReply {
    if let Some(body) = unsafe { body(env, response) } {
        let headers = if headers.is_null() {
            Some(Vec::new())
        } else {
            unsafe { text(env, headers) }.map(|text| parse_header_lines(&text))
        };
        if let Some(headers) = headers {
            return HostReply {
                status,
                headers,
                body,
            };
        }
    }
    // Keystore statuses occupy 0 through 2. HTTP uses negative or three-digit statuses.
    HostReply {
        status: match status {
            ..=-1 | 1 | 2 => status,
            0 => 2,
            _ => -1,
        },
        ..HostReply::default()
    }
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; `headers` null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudStreamHead(
    env: JniEnvPtr,
    _class: JClass,
    handle_id: JLong,
    stream: JLong,
    status: JLong,
    headers: JString,
) -> JBoolean {
    let headers = unsafe { text(env, headers) }
        .map(|text| parse_header_lines(&text))
        .unwrap_or_default();
    let accepted = handle(handle_id)
        .is_some_and(|h| h.runtime.host().stream_head(stream as u64, status, headers));
    JBoolean::from(accepted)
}

/// # Safety
/// `env` must be a valid `JNIEnv*`; `chunk` null or a valid `jbyteArray` with at least `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudStreamChunk(
    env: JniEnvPtr,
    _class: JClass,
    handle_id: JLong,
    stream: JLong,
    chunk: JObject,
    length: JInt,
) -> JInt {
    let Some(bytes) = (unsafe { body_prefix(env, chunk, length) }) else {
        if let Some(h) = handle(handle_id) {
            h.runtime.host().stream_end(stream as u64, false);
        }
        return crate::cloud::STREAM_FLOW_CANCELLED;
    };
    handle(handle_id).map_or(crate::cloud::STREAM_FLOW_CANCELLED, |h| {
        h.runtime.host().stream_chunk(stream as u64, bytes)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCloudStreamEnd(
    _env: JniEnvPtr,
    _class: JClass,
    handle_id: JLong,
    stream: JLong,
    ok: JBoolean,
) -> JBoolean {
    let ended =
        handle(handle_id).is_some_and(|h| h.runtime.host().stream_end(stream as u64, ok != 0));
    JBoolean::from(ended)
}

#![allow(unsafe_code)]

use core::{ffi::c_void, ptr::null_mut};
use std::sync::Arc;

use playground::block_flow::AudioMetadata;

use crate::{
    audio::{AudioToken, PlaybackEvent, WAVEFORM_LIMIT, global},
    jni_bridge::{
        JBoolean, JClass, JFloat, JInt, JLong, JObject, JSize,
        Java_app_affine_pro_host_NativeBridge_nativeRequestFrame, JniEnvPtr, with_host_ref,
    },
    jni_interaction::{JByteArray, JFloatArray},
};

const COMMAND_FIELDS: JSize = 6;
const GET_ARRAY_LENGTH: usize = 171;
const GET_FLOAT_ARRAY_REGION: usize = 205;
const SET_BYTE_ARRAY_REGION: usize = 208;
const SET_LONG_ARRAY_REGION: usize = 212;
const EXCEPTION_CHECK: usize = 228;

type GetArrayLength = unsafe extern "C" fn(JniEnvPtr, JObject) -> JSize;
type GetFloatArrayRegion = unsafe extern "C" fn(JniEnvPtr, JFloatArray, JSize, JSize, *mut JFloat);
type SetByteArrayRegion = unsafe extern "C" fn(JniEnvPtr, JByteArray, JSize, JSize, *const u8);
type SetLongArrayRegion = unsafe extern "C" fn(JniEnvPtr, JObject, JSize, JSize, *const JLong);
type ExceptionCheck = unsafe extern "C" fn(JniEnvPtr) -> JBoolean;

struct JniArrayAccess {
    table: *const *const c_void,
    length: GetArrayLength,
    check: ExceptionCheck,
}

impl JniArrayAccess {
    unsafe fn new(env: JniEnvPtr, array: JObject) -> Option<Self> {
        if env.is_null() || array.is_null() {
            return None;
        }
        let table = unsafe { *env.cast::<*const *const c_void>() };
        if table.is_null() {
            return None;
        }
        let length = unsafe { *table.add(GET_ARRAY_LENGTH) };
        let check = unsafe { *table.add(EXCEPTION_CHECK) };
        if length.is_null() || check.is_null() {
            return None;
        }
        let check: ExceptionCheck = unsafe { core::mem::transmute(check) };
        if unsafe { check(env) } != 0 {
            return None;
        }
        Some(Self {
            table,
            length: unsafe { core::mem::transmute::<*const c_void, GetArrayLength>(length) },
            check,
        })
    }

    unsafe fn length(&self, env: JniEnvPtr, array: JObject) -> Option<JSize> {
        let length = unsafe { (self.length)(env, array) };
        (unsafe { (self.check)(env) } == 0).then_some(length)
    }
}

fn token(scope: JLong, resource: JLong, play: JLong) -> Option<AudioToken> {
    (scope > 0 && resource > 0 && play >= 0).then_some(AudioToken {
        scope: scope as u64,
        resource: resource as u64,
        play: play as u64,
    })
}

fn host_exists(handle: JLong) -> bool {
    with_host_ref(handle, |_| ()).is_some()
}

fn request_frame(handle: JLong, changed: bool) -> JBoolean {
    if changed {
        Java_app_affine_pro_host_NativeBridge_nativeRequestFrame(null_mut(), null_mut(), handle);
    }
    u8::from(changed)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioHasPendingCommands(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    probes_allowed: JBoolean,
) -> JBoolean {
    u8::from(handle != 0 && global().has_commands(probes_allowed != 0) && host_exists(handle))
}

/// # Safety
/// The environment and command array must be null or valid JNI arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioNextCommand(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    probes_allowed: JBoolean,
    output: JObject,
) -> JBoolean {
    if !host_exists(handle) {
        return 0;
    }
    let Some(access) = (unsafe { JniArrayAccess::new(env, output) }) else {
        return 0;
    };
    if unsafe { access.length(env, output) } != Some(COMMAND_FIELDS) {
        return 0;
    }
    let set = unsafe { *access.table.add(SET_LONG_ARRAY_REGION) };
    if set.is_null() {
        return 0;
    }
    let Some(cmd) = global().next_command(probes_allowed != 0) else {
        return 0;
    };
    let set: SetLongArrayRegion = unsafe { core::mem::transmute(set) };
    let fields = [
        cmd.kind as JLong,
        cmd.token.scope as JLong,
        cmd.token.resource as JLong,
        cmd.token.play as JLong,
        (cmd.position_secs * 1000.0).round() as JLong,
        JLong::from(cmd.rate.to_bits()),
    ];
    unsafe { set(env, output, 0, COMMAND_FIELDS, fields.as_ptr()) };
    u8::from(unsafe { (access.check)(env) } == 0)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioResourceSize(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
    play: JLong,
) -> JLong {
    if !host_exists(handle) {
        return -1;
    }
    token(scope, resource, play)
        .and_then(|token| global().resource_bytes(token))
        .map_or(-1, |bytes| bytes.len() as JLong)
}

/// # Safety
/// The environment and destination array must be null or valid JNI arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioReadAt(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
    play: JLong,
    position: JLong,
    buffer: JByteArray,
    offset: JInt,
    size: JInt,
) -> JInt {
    let Some(end) = offset.checked_add(size) else {
        return -1;
    };
    if position < 0 || offset < 0 || size < 0 || !host_exists(handle) {
        return -1;
    }
    let Some(access) = (unsafe { JniArrayAccess::new(env, buffer) }) else {
        return -1;
    };
    if unsafe { access.length(env, buffer) }.is_none_or(|len| end > len) {
        return -1;
    }
    let Some(bytes) = token(scope, resource, play).and_then(|token| global().resource_bytes(token))
    else {
        return -1;
    };
    if size == 0 {
        return 0;
    }
    let Ok(start) = usize::try_from(position) else {
        return -1;
    };
    if start >= bytes.len() {
        return -1;
    }
    let count = (bytes.len() - start).min(size as usize);
    let set = unsafe { *access.table.add(SET_BYTE_ARRAY_REGION) };
    if set.is_null() {
        return -1;
    }
    let set: SetByteArrayRegion = unsafe { core::mem::transmute(set) };
    unsafe { set(env, buffer, offset, count as JSize, bytes[start..].as_ptr()) };
    if unsafe { (access.check)(env) } != 0 {
        -1
    } else {
        count as JInt
    }
}

/// # Safety
/// The environment and waveform array must be null or valid JNI arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioDeliverProbeReady(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
    duration_secs: f64,
    waveform: JFloatArray,
) -> JBoolean {
    let Some(token) = token(scope, resource, 0) else {
        return 0;
    };
    if !host_exists(handle) || !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0;
    }
    let Some(access) = (unsafe { JniArrayAccess::new(env, waveform) }) else {
        return 0;
    };
    let Some(len) = (unsafe { access.length(env, waveform) })
        .filter(|len| (1..=WAVEFORM_LIMIT as JSize).contains(len))
    else {
        return 0;
    };
    let get = unsafe { *access.table.add(GET_FLOAT_ARRAY_REGION) };
    if get.is_null() {
        return 0;
    }
    let get: GetFloatArrayRegion = unsafe { core::mem::transmute(get) };
    let mut values = [0.0; WAVEFORM_LIMIT];
    unsafe { get(env, waveform, 0, len, values.as_mut_ptr()) };
    let values = &values[..len as usize];
    if unsafe { (access.check)(env) } != 0
        || !values.iter().all(|value| (0.0..=1.0).contains(value))
    {
        return 0;
    }
    request_frame(
        handle,
        global().deliver_probe(
            token,
            Some(AudioMetadata {
                duration_secs,
                waveform: Arc::from(values),
            }),
        ),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioDeliverProbeFailed(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
) -> JBoolean {
    let Some(token) = token(scope, resource, 0) else {
        return 0;
    };
    if !host_exists(handle) {
        return 0;
    }
    request_frame(handle, global().deliver_probe(token, None))
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioPlaybackState(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
    play: JLong,
    event: JInt,
    position_ms: JLong,
    duration_ms: JLong,
    rate: JFloat,
) -> JBoolean {
    let Some(token) = token(scope, resource, play).filter(|token| token.play != 0) else {
        return 0;
    };
    let event = match event {
        1 => PlaybackEvent::Playing,
        2 => PlaybackEvent::Paused,
        3 => PlaybackEvent::Ended,
        4 => PlaybackEvent::Failed,
        5 => PlaybackEvent::Unavailable,
        6 => PlaybackEvent::Progress,
        _ => return 0,
    };
    if position_ms < 0 || duration_ms < 0 || !rate.is_finite() || !host_exists(handle) {
        return 0;
    }
    request_frame(
        handle,
        global().deliver_playback(
            token,
            event,
            position_ms as f64 / 1000.0,
            duration_ms as f64 / 1000.0,
            rate,
        ),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeAudioPauseForLifecycle(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    scope: JLong,
    resource: JLong,
    play: JLong,
    position_ms: JLong,
) -> JBoolean {
    if !host_exists(handle) {
        return 0;
    }
    let sampled = token(scope, resource, play)
        .filter(|token| token.play != 0 && position_ms >= 0)
        .map(|token| (token, position_ms as f64 / 1000.0));
    request_frame(handle, global().pause_active_for_lifecycle(sampled))
}

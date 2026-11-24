#![allow(unsafe_code)]

use std::{
    cell::Cell,
    ptr::null_mut,
    sync::atomic::{AtomicUsize, Ordering},
};

use playground::block_flow::{
    AudioPlaybackHost, AudioPlaybackKey, AudioProbeResult, AudioResourceKey, subscribe_audio_wakeup,
};

use crate::{
    AndroidHostState,
    audio::{global, install},
    jni_audio::*,
    jni_bridge::{
        JBoolean, JFloat, JLong, JObject, JSize,
        Java_app_affine_pro_host_NativeBridge_nativeDestroyHost, JniEnvPtr, insert_test_host,
        with_host_mut, with_host_ref,
    },
    jni_interaction::JFloatArray,
};
use playground::block_flow::AudioMetadata;
use std::{ffi::c_void, sync::Arc};

const COMMAND_FIELDS: JSize = 6;

#[derive(Default)]
struct Array {
    len: JSize,
    longs: [JLong; COMMAND_FIELDS as usize],
    floats: [JFloat; 3],
    bytes: [u8; 8],
}

#[repr(C)]
struct Env {
    slots: *const *const c_void,
    exception: Cell<bool>,
}

unsafe extern "C" fn len(_: JniEnvPtr, array: JObject) -> JSize {
    unsafe { (*array.cast::<Array>()).len }
}

unsafe extern "C" fn check(env: JniEnvPtr) -> JBoolean {
    u8::from(unsafe { (*env.cast::<Env>()).exception.get() })
}

unsafe extern "C" fn read_float(
    _: JniEnvPtr,
    array: JObject,
    _: JSize,
    count: JSize,
    output: *mut JFloat,
) {
    unsafe {
        std::ptr::copy_nonoverlapping(
            (*array.cast::<Array>()).floats.as_ptr(),
            output,
            count as usize,
        )
    };
}

unsafe extern "C" fn set_long(
    _: JniEnvPtr,
    array: JObject,
    _: JSize,
    count: JSize,
    input: *const JLong,
) {
    unsafe {
        std::ptr::copy_nonoverlapping(
            input,
            (*array.cast::<Array>()).longs.as_mut_ptr(),
            count as usize,
        )
    };
}

unsafe extern "C" fn set_bytes(
    _: JniEnvPtr,
    array: JObject,
    offset: JSize,
    count: JSize,
    input: *const u8,
) {
    unsafe {
        std::ptr::copy_nonoverlapping(
            input,
            (*array.cast::<Array>())
                .bytes
                .as_mut_ptr()
                .add(offset as usize),
            count as usize,
        )
    };
}

#[test]
fn jni_reads_bounded_slices_validates_waveforms_and_only_wakes_for_playback_transitions() {
    install();
    let mut slots: [*const c_void; 229] = [std::ptr::null(); 229];
    slots[171] = len as *const c_void;
    slots[205] = read_float as *const c_void;
    slots[212] = set_long as *const c_void;
    slots[228] = check as *const c_void;
    slots[208] = set_bytes as *const c_void;
    let mut jvm = Env {
        slots: slots.as_ptr(),
        exception: Cell::new(false),
    };
    let jni: JniEnvPtr = (&mut jvm as *mut Env).cast();
    let null = null_mut();
    let handle = 847_061;
    insert_test_host(handle, AndroidHostState::new());

    let key = AudioResourceKey {
        scope_id: 481_000,
        source_id: "audio".into(),
        content_hash: 42,
    };
    let raw = Arc::new(vec![0, 128, 255, 62, 97, 13, 4]);
    assert_eq!(
        global().probe_audio(&key, "audio/mpeg", &raw),
        AudioProbeResult::Pending
    );
    let mut packet = Array {
        len: COMMAND_FIELDS - 1,
        ..Array::default()
    };
    let packet_ptr: JObject = (&mut packet as *mut Array).cast();
    let next = Java_app_affine_pro_host_NativeBridge_nativeAudioNextCommand;
    assert_eq!(unsafe { next(null, null, handle, 1, packet_ptr) }, 0);
    assert_eq!(unsafe { next(jni, null, handle, 1, null) }, 0);
    assert_eq!(unsafe { next(jni, null, 0, 1, packet_ptr) }, 0);
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 0);
    packet.len = COMMAND_FIELDS;
    let has = Java_app_affine_pro_host_NativeBridge_nativeAudioHasPendingCommands;
    assert_eq!(has(jni, null, handle, 0), 0);
    assert_eq!(has(jni, null, handle, 1), 1);
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 1);
    let [kind, scope, resource, play, _, _] = packet.longs;
    assert_eq!(kind, 1);
    assert_eq!(scope, key.scope_id as JLong);
    assert_eq!(play, 0);

    let size = Java_app_affine_pro_host_NativeBridge_nativeAudioResourceSize;
    let read = Java_app_affine_pro_host_NativeBridge_nativeAudioReadAt;
    let mut buffer = Array {
        len: 8,
        bytes: [99; 8],
        ..Array::default()
    };
    let buffer_ptr: JObject = (&mut buffer as *mut Array).cast();
    assert_eq!(size(jni, null, handle, scope, resource, 0), 7);
    assert_eq!(size(jni, null, handle, scope, resource + 1, 0), -1);
    assert_eq!(size(jni, null, handle, scope, resource, -1), -1);
    assert_eq!(
        unsafe { read(null, null, handle, scope, resource, 0, 0, buffer_ptr, 0, 1) },
        -1
    );
    assert_eq!(
        unsafe { read(jni, null, handle, scope, resource, 0, 0, null, 0, 1) },
        -1
    );
    assert_eq!(
        unsafe {
            read(
                jni,
                null,
                handle,
                scope,
                resource + 1,
                0,
                0,
                buffer_ptr,
                0,
                1,
            )
        },
        -1
    );
    for (position, offset, count) in [
        (-1, 0, 1),
        (0, -1, 1),
        (0, 0, -1),
        (0, 7, 2),
        (0, 9, 0),
        (0, i32::MAX, 1),
        (7, 0, 1),
        (i64::MAX, 0, 1),
    ] {
        assert_eq!(
            unsafe {
                read(
                    jni, null, handle, scope, resource, 0, position, buffer_ptr, offset, count,
                )
            },
            -1
        );
    }
    jvm.exception.set(true);
    assert_eq!(
        unsafe { read(jni, null, handle, scope, resource, 0, 0, buffer_ptr, 0, 1) },
        -1
    );
    jvm.exception.set(false);
    assert_eq!(
        unsafe { read(jni, null, handle, scope, resource, 0, 7, buffer_ptr, 8, 0) },
        0
    );
    assert_eq!(buffer.bytes, [99; 8]);
    for (position, offset, count) in [(5, 1, 3), (1, 4, 3), (0, 6, 2)] {
        let expected = &raw[position..raw.len().min(position + count)];
        assert_eq!(
            unsafe {
                read(
                    jni,
                    null,
                    handle,
                    scope,
                    resource,
                    0,
                    position as JLong,
                    buffer_ptr,
                    offset as JSize,
                    count as JSize,
                )
            },
            expected.len() as JSize
        );
        assert_eq!(&buffer.bytes[offset..offset + expected.len()], expected);
    }

    let deliver = Java_app_affine_pro_host_NativeBridge_nativeAudioDeliverProbeReady;
    let mut wave = Array {
        len: 1001,
        floats: [0.5, 1.0, f32::NAN],
        ..Array::default()
    };
    let wave_ptr: JFloatArray = (&mut wave as *mut Array).cast();
    assert_eq!(
        unsafe { deliver(jni, null, handle, scope, resource, 8.0, null) },
        0
    );
    assert_eq!(
        unsafe { deliver(jni, null, handle, scope, resource, 8.0, wave_ptr) },
        0
    );
    wave.len = 3;
    assert_eq!(
        unsafe { deliver(jni, null, handle, scope, resource, 8.0, wave_ptr) },
        0
    );
    wave.floats[2] = 0.0;
    assert_eq!(
        unsafe { deliver(jni, null, handle, scope, resource, f64::NAN, wave_ptr) },
        0
    );
    assert_eq!(
        unsafe { deliver(jni, null, handle, scope, resource, 8.0, wave_ptr) },
        1
    );
    assert_eq!(
        global().probe_audio(&key, "audio/mpeg", &raw),
        AudioProbeResult::Ready(AudioMetadata {
            duration_secs: 8.0,
            waveform: Arc::from(wave.floats)
        })
    );
    assert_eq!(
        Java_app_affine_pro_host_NativeBridge_nativeAudioDeliverProbeFailed(
            jni, null, handle, scope, resource,
        ),
        0
    );

    let playback = Java_app_affine_pro_host_NativeBridge_nativeAudioPlaybackState;
    assert_eq!(
        playback(jni, null, handle, scope, resource, 1, 999, 0, 0, 1.0),
        0
    );
    assert_eq!(
        playback(jni, null, handle, scope, resource, 1, 1, -1, 0, 1.0),
        0
    );
    assert_eq!(
        playback(jni, null, handle, scope, resource, 1, 1, 0, 0, f32::NAN),
        0
    );
    assert_eq!(
        Java_app_affine_pro_host_NativeBridge_nativeAudioPauseForLifecycle(
            jni, null, 0, scope, resource, 1, 0,
        ),
        0
    );
    assert_eq!(size(jni, null, handle, scope, resource, 0), -1);
    let key_playback = AudioPlaybackKey {
        scope_id: key.scope_id,
        block_id: "block".into(),
        source_id: key.source_id.clone(),
        content_hash: key.content_hash,
        play_seq: 1,
    };
    global().play(&key_playback, "audio/mpeg", &raw, 0.0, 1.0);
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 1);
    let [kind, scope, playback_resource, play_id, _, _] = packet.longs;
    assert_eq!(kind, 2);
    assert_eq!(
        size(jni, null, handle, scope, playback_resource, play_id),
        7
    );
    let wakes = Arc::new(AtomicUsize::new(0));
    let _subscription = subscribe_audio_wakeup(
        key.scope_id,
        Arc::new({
            let wakes = wakes.clone();
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        }),
    );
    let pending_frame = || with_host_ref(handle, |host| host.surface.pending_frame).unwrap();
    with_host_mut(handle, |host| host.surface.pending_frame = false);
    for step in 1..=8 {
        assert_eq!(
            playback(
                jni,
                null,
                handle,
                scope,
                playback_resource,
                play_id,
                6,
                step * 125,
                9_999,
                1.0
            ),
            0
        );
        assert_eq!(
            global().playback_snapshot(&key_playback).position_secs,
            step as f64 / 8.0
        );
        assert!(!pending_frame());
    }
    assert_eq!(wakes.load(Ordering::Relaxed), 0);
    assert_eq!(
        playback(
            jni,
            null,
            handle,
            scope,
            playback_resource,
            play_id,
            1,
            1750,
            9_999,
            1.0
        ),
        1
    );
    assert_eq!(
        global().playback_snapshot(&key_playback).position_secs,
        1.75
    );
    assert_eq!(global().playback_snapshot(&key_playback).duration_secs, 8.0);
    assert_eq!(wakes.load(Ordering::Relaxed), 1);
    assert!(pending_frame());

    global().invalidate(&key);
    assert_eq!(
        size(jni, null, handle, scope, playback_resource, play_id),
        -1
    );
    assert_eq!(
        unsafe {
            read(
                jni,
                null,
                handle,
                scope,
                playback_resource,
                play_id,
                0,
                buffer_ptr,
                0,
                1,
            )
        },
        -1
    );
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 1);

    let last = AudioResourceKey {
        content_hash: 43,
        ..key
    };
    global().probe_audio(&last, "audio/mpeg", &raw);
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 1);
    let last_resource = packet.longs[2];
    assert_eq!(size(jni, null, handle, scope, last_resource, 0), 7);
    global().release_scope(last.scope_id);
    assert_eq!(
        unsafe {
            read(
                jni,
                null,
                handle,
                scope,
                last_resource,
                0,
                0,
                buffer_ptr,
                0,
                1,
            )
        },
        -1
    );
    assert_eq!(unsafe { next(jni, null, handle, 1, packet_ptr) }, 1);
    Java_app_affine_pro_host_NativeBridge_nativeDestroyHost(null, null, handle);
    assert_eq!(has(jni, null, handle, 1), 0);
}

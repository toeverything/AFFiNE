#![allow(unsafe_code)]

//! Hand-written `extern "C"` JNI exports that create a host with its root view (a bare page
//! editor, or the mobile product shell with `Home`, `Explorer`, `Journals`, `Search`,
//! `Settings`, and the `Page` route), and the shell's own exports.
//!
//! `nativeHandleBack`, text input, selection, and frame exports in the sibling modules
//! reach the shell through the same editor runtime.

use std::path::Path;

use affine_mobile::MobileA11yAction;
use playground::FormFactor;

use crate::{
    editor_runtime::{AndroidEditorRuntime, with_editor_mut},
    jni_bridge::{
        JBoolean, JClass, JInt, JLong, JString, JniEnvPtr, create_host, new_jstring,
        read_jstring_utf8, with_host_mut,
    },
    shell_workspace::ShellLaunch,
};

/// Creates a host whose root view is one bare page editor with an empty document.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCreateHost(
    env: JniEnvPtr,
    class: JClass,
) -> JLong {
    crate::audio::install();
    let runtime = AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false);
    create_host(env, class, runtime)
}

/// Creates a host whose root view is the mobile shell. It keeps Home read-only until
/// `nativeShellMountWorkspaces` mounts the local workspaces.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `language_tag` must be null or a valid `jstring`.
#[cfg(feature = "entry")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCreateShellHost(
    env: JniEnvPtr,
    class: JClass,
    language_tag: JString,
    now_ms: JLong,
    utc_offset_minutes: JInt,
    dark: JBoolean,
) -> JLong {
    unsafe {
        create_shell_host(
            env,
            class,
            language_tag,
            now_ms,
            utc_offset_minutes,
            dark,
            None,
        )
    }
}

/// Creates the host of `nativeCreateShellHost` and runs `configure` on the new shell.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `language_tag` must be null or a valid `jstring`.
pub unsafe fn create_shell_host(
    env: JniEnvPtr,
    class: JClass,
    language_tag: JString,
    now_ms: JLong,
    utc_offset_minutes: JInt,
    dark: JBoolean,
    configure: Option<affine_mobile::ShellConfigure>,
) -> JLong {
    crate::audio::install();
    let tag = unsafe { read_jstring_utf8(env, language_tag) }.unwrap_or_else(|| "en".into());
    let mut launch = ShellLaunch::new(&tag, now_ms, utc_offset_minutes, dark != 0);
    launch.configure = configure;
    let runtime = AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch);
    create_host(env, class, runtime)
}

/// Capture the installation and last local mount before the receiver copies attachments.
///
/// # Safety
/// The environment and the directory string must be valid JNI arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeIncomingShareScope(
    env: JniEnvPtr,
    _class: JClass,
    files_dir: JString,
) -> JString {
    let scope = unsafe { read_jstring_utf8(env, files_dir) }
        .and_then(|dir| crate::first_workspace::incoming_share_scope(Path::new(&dir)));
    scope.map_or(core::ptr::null_mut(), |scope| unsafe {
        new_jstring(env, &scope)
    })
}

/// Start one disk batch. Never carry a failed in-memory enqueue to another mount.
/// The disk manifest and the database receipts remain authoritative.
///
/// # Safety
/// The environment and both strings must be valid JNI arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeBeginShellShareBatch(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    files_dir: JString,
    scope: JString,
) -> JString {
    let (Some(dir), Some(scope)) = (unsafe { read_jstring_utf8(env, files_dir) }, unsafe {
        read_jstring_utf8(env, scope)
    }) else {
        return core::ptr::null_mut();
    };
    let key = with_editor_mut(handle, |ed| ed.share_destination(Path::new(&dir), &scope)).flatten();
    let Some(key) = key else {
        return core::ptr::null_mut();
    };
    with_host_mut(handle, |host| {
        host.islands.share_queue = Default::default();
    });
    unsafe { new_jstring(env, &key) }
}

/// Returns the shell route: `0` bare editor root, `1` Home, `2` Explorer, `3` Journals,
/// `4` Search, `5` Page, `6` Settings.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellRoute(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    with_editor_mut(handle, |ed| JInt::from(ed.shell_route())).unwrap_or(0)
}

/// Returns the shell's latest accessibility tree as JSON (`rootId`, `nodes` with `bounds` in
/// dp), or null before the first frame.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellAccessibilityJson(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JString {
    match with_editor_mut(handle, |ed| ed.shell_accessibility_json()).flatten() {
        Some(json) => unsafe { new_jstring(env, &json) },
        None => core::ptr::null_mut(),
    }
}

/// Returns the number of changed accessibility trees the shell published.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellAccessibilityPublishCount(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JLong {
    with_editor_mut(handle, |ed| {
        ed.shell
            .as_ref()
            .map_or(0, |shell| shell.a11y.publish_count() as JLong)
    })
    .unwrap_or(0)
}

/// Focus or activate a shell control by its accessibility ID. Returns 1 on success, 0 if the
/// action was refused, or -1 if the host owns the control.
///
/// # Safety
/// `env` must be a valid `JNIEnv*` and `node_id` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellPerformAccessibilityAction(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    node_id: JString,
    focus: JBoolean,
) -> JInt {
    let Some(node_id) = (unsafe { read_jstring_utf8(env, node_id) }) else {
        return 0;
    };
    let action = if focus != 0 {
        MobileA11yAction::Focus
    } else {
        MobileA11yAction::Activate
    };
    with_editor_mut(handle, |editor| {
        let Some(shell) = editor.root.shell() else {
            return 0;
        };
        match editor.app.update(|cx| {
            shell.update(cx, |shell, window, cx| {
                shell.perform_platform_a11y_action(&node_id, action, window, cx)
            })
        }) {
            Ok(Some(true)) => {
                editor.window.request_frame_now();
                1
            }
            Ok(Some(false)) | Err(_) => 0,
            Ok(None) => -1,
        }
    })
    .unwrap_or(0)
}

/// Replaces the temporary view with the allowlisted local workspaces `space_ids_json` (a JSON array of
/// workspace IDs) under `<filesDir>/workspaces/workspace/local/`, and mounts the one that the
/// shell showed last, else the first. A missing database stays absent.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; the strings must be null or valid `jstring`s.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellMountWorkspaces(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    files_dir: JString,
    space_ids_json: JString,
    now_ms: JLong,
) -> JBoolean {
    let (Some(dir), Some(ids)) = (unsafe {
        (
            read_jstring_utf8(env, files_dir),
            read_jstring_utf8(env, space_ids_json),
        )
    }) else {
        return 0;
    };
    let Ok(space_ids) = serde_json::from_str::<Vec<String>>(&ids) else {
        return 0;
    };
    if !space_ids.is_empty()
        && !with_host_mut(handle, |host| {
            host.is_local_workspace_import_ready()
                && host
                    .workspace_catalog
                    .permits_mount(Path::new(&dir), &space_ids)
                && space_ids
                    .iter()
                    .all(|id| !host.failed_local_workspace_mounts.contains(id))
        })
        .unwrap_or(false)
    {
        return 0;
    }
    let mounted = with_editor_mut(handle, |ed| {
        ed.mount_shell_workspaces(Path::new(&dir), &space_ids, now_ms)
    })
    .unwrap_or(false);
    let _ = with_host_mut(handle, |host| host.surface.request_frame());
    u8::from(mounted)
}

/// Opens an `affine://workspace/`, `affine://share/`, or `affine://invite/` link, or the same
/// path of a server, in the shell. Returns `false` for another URL. The URL is never logged.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `url` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellOpenUrl(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    url: JString,
) -> JBoolean {
    let Some(url) = (unsafe { read_jstring_utf8(env, url) }) else {
        return 0;
    };
    let opened = with_editor_mut(handle, |ed| ed.open_shell_url(&url)).unwrap_or(false);
    let _ = with_host_mut(handle, |host| host.surface.request_frame());
    u8::from(opened)
}

/// Commits the shell's changes to the mounted workspace now; the shell also syncs them every
/// second. Returns the number of written rows (`0` without pending changes), or `-1` when
/// no workspace is mounted or the commit fails.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellFlushWorkspace(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JLong {
    with_editor_mut(handle, AndroidEditorRuntime::flush_shell_workspace).unwrap_or(-1)
}

/// Whether a commit or a page load of the mounted workspace runs. The shell refuses to detach
/// the store until it ends. Only the parity check of the `host-jni` build calls it.
#[cfg(feature = "host-jni")]
#[unsafe(no_mangle)]
pub extern "C" fn Java_ShellWork_nativeHasPendingWork(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JBoolean {
    u8::from(with_editor_mut(handle, AndroidEditorRuntime::has_pending_shell_work).unwrap_or(false))
}

/// Frees the block search index of the shown workspace when the system trims the memory of the
/// app. The next block search builds it again. Returns `false` when no workspace is mounted.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellReleaseMemory(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JBoolean {
    u8::from(with_editor_mut(handle, AndroidEditorRuntime::release_shell_memory).unwrap_or(false))
}

/// Follows the system dark mode: the shell resolves its `System` theme preference with it.
/// Returns `false` when the host root is not the shell.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellSetSystemDark(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    dark: JBoolean,
) -> JBoolean {
    let applied =
        with_editor_mut(handle, |ed| ed.set_shell_system_dark(dark != 0)).unwrap_or(false);
    if applied {
        let _ = with_host_mut(handle, |host| host.surface.request_frame());
    }
    u8::from(applied)
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeTakeMediaRequest(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    with_editor_mut(handle, AndroidEditorRuntime::take_native_media_request).unwrap_or(0) as JInt
}

/// # Safety
/// The JVM must supply valid JNI references.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeIngestMedia(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    request: JInt,
    filename: JString,
    mime: JString,
    bytes: crate::jni_bridge::JObject,
) -> JBoolean {
    let Some(bytes) = (unsafe {
        crate::jni_islands::read_jbyte_array_bounded(
            env,
            bytes,
            affine_mobile::MAX_PICKED_MEDIA_BYTES,
        )
    }) else {
        return 0;
    };
    let input = affine_client::PickedMediaInput {
        filename: unsafe { read_jstring_utf8(env, filename) }.unwrap_or_default(),
        mime_type: unsafe { read_jstring_utf8(env, mime) }.unwrap_or_default(),
        bytes,
        dimensions: None,
        caption: String::new(),
    };
    u8::from(
        with_editor_mut(handle, |editor| {
            editor.ingest_native_media(request as u32, input)
        })
        .unwrap_or(false),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeShellHasBackDestination(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JBoolean {
    u8::from(with_editor_mut(handle, |editor| editor.shell_has_back_destination()).unwrap_or(false))
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeTakeShellHaptic(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> JInt {
    JInt::from(with_editor_mut(handle, AndroidEditorRuntime::take_shell_haptic).unwrap_or(0))
}

/// # Safety
/// The JVM must supply valid JNI references.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeApplyCloudEvent(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    json: JString,
) -> JBoolean {
    let Some(json) = (unsafe { read_jstring_utf8(env, json) }) else {
        return 0;
    };
    u8::from(
        with_editor_mut(handle, |editor| editor.apply_native_cloud_event(&json)).unwrap_or(false),
    )
}

/// # Safety
/// The JVM must provide a valid JNI environment.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeTakeExport(
    env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
) -> crate::jni_interaction::JByteArray {
    let Some(payload) = with_editor_mut(handle, AndroidEditorRuntime::take_native_export).flatten()
    else {
        return core::ptr::null_mut();
    };
    let generation = payload.generation;
    let raw = unsafe { new_jbyte_array(env, &payload.into_host_bytes()) };
    if raw.is_null() {
        let _ = with_editor_mut(handle, |editor| {
            editor.finish_native_export(generation, affine_mobile::ExportOutcome::Failed)
        });
    }
    raw
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeExportIsCurrent(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    generation: JLong,
) -> JBoolean {
    u8::from(
        with_editor_mut(handle, |editor| {
            editor.native_export_is_current(generation as u64)
        })
        .unwrap_or(false),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeFinishExport(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    generation: JLong,
    outcome: JInt,
) {
    let _ = with_editor_mut(handle, |editor| {
        editor.finish_native_export(
            generation as u64,
            affine_mobile::ExportOutcome::from_host(outcome),
        );
    });
}

/// Update mobile background image prefetch network metering from Android `ConnectivityManager`
/// and wake the shell host loop when the unmetered state changes.
#[unsafe(no_mangle)]
pub extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeSetNetworkUnmetered(
    _env: JniEnvPtr,
    _class: JClass,
    handle: JLong,
    unmetered: JBoolean,
) {
    let metering = if unmetered != 0 {
        affine_client::space_sync::NetworkMetering::Unmetered
    } else {
        affine_client::space_sync::NetworkMetering::Metered
    };
    let changed = with_host_mut(handle, |host| {
        affine_mobile::workspace_bridge::set_mobile_network_metering_for_epoch(
            host.network_host_epoch,
            metering,
        )
    })
    .unwrap_or(false);
    if changed {
        crate::jni_bridge::Java_app_affine_pro_host_NativeBridge_nativeRequestFrame(
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            handle,
        );
    }
}

/// # Safety
/// The JVM must provide a valid JNI environment.
unsafe fn new_jbyte_array(env: JniEnvPtr, bytes: &[u8]) -> crate::jni_interaction::JByteArray {
    let Ok(len) = crate::jni_bridge::JSize::try_from(bytes.len()) else {
        return core::ptr::null_mut();
    };
    if env.is_null() {
        return core::ptr::null_mut();
    }
    use core::ffi::c_void;
    type NewByteArray = unsafe extern "C" fn(JniEnvPtr, i32) -> crate::jni_interaction::JByteArray;
    type SetByteArrayRegion =
        unsafe extern "C" fn(JniEnvPtr, crate::jni_interaction::JByteArray, i32, i32, *const i8);
    type ExceptionCheck = unsafe extern "C" fn(JniEnvPtr) -> JBoolean;
    const JNI_NEW_BYTE_ARRAY_INDEX: usize = 176;
    const JNI_SET_BYTE_ARRAY_REGION_INDEX: usize = 208;
    const JNI_EXCEPTION_CHECK_INDEX: usize = 228;

    let vtable = unsafe { *(env as *const *const *const c_void) };
    if vtable.is_null() {
        return core::ptr::null_mut();
    }
    let new = unsafe { *vtable.add(JNI_NEW_BYTE_ARRAY_INDEX) };
    let set = unsafe { *vtable.add(JNI_SET_BYTE_ARRAY_REGION_INDEX) };
    let check = unsafe { *vtable.add(JNI_EXCEPTION_CHECK_INDEX) };
    if new.is_null() || set.is_null() || check.is_null() {
        return core::ptr::null_mut();
    }
    let new: NewByteArray = unsafe { core::mem::transmute(new) };
    let set: SetByteArrayRegion = unsafe { core::mem::transmute(set) };
    let check: ExceptionCheck = unsafe { core::mem::transmute(check) };
    let array = unsafe { new(env, len) };
    if array.is_null() || unsafe { check(env) } != 0 {
        return core::ptr::null_mut();
    }
    unsafe { set(env, array, 0, len, bytes.as_ptr().cast()) };
    if unsafe { check(env) } != 0 {
        return core::ptr::null_mut();
    }
    array
}

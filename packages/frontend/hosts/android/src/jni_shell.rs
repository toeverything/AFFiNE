#![allow(unsafe_code)]

//! Hand-written `extern "C"` JNI exports that create a host with its root view (a bare page
//! editor, or the mobile product shell with `Home`, `Explorer`, `Journals`, `Search`,
//! `Settings`, and the `Page` route), and the shell's own exports.
//!
//! `nativeHandleBack`, text input, selection, and frame exports in the sibling modules
//! reach the shell through the same editor runtime.

use std::path::Path;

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
    let runtime = AndroidEditorRuntime::new(412.0, 915.0, 2.625, FormFactor::Phone, false);
    create_host(env, class, runtime)
}

/// Creates a host whose root view is the mobile shell. It shows the showcase workspaces until
/// `nativeShellMountWorkspaces` mounts the local workspaces.
///
/// # Safety
/// `env` must be a valid `JNIEnv*`; `language_tag` must be null or a valid `jstring`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Java_app_affine_pro_host_NativeBridge_nativeCreateShellHost(
    env: JniEnvPtr,
    class: JClass,
    language_tag: JString,
    now_ms: JLong,
    utc_offset_minutes: JInt,
    dark: JBoolean,
) -> JLong {
    let tag = unsafe { read_jstring_utf8(env, language_tag) }.unwrap_or_else(|| "en".into());
    let launch = ShellLaunch::new(&tag, now_ms, utc_offset_minutes, dark != 0);
    let runtime = AndroidEditorRuntime::new_shell(412.0, 915.0, 2.625, FormFactor::Phone, &launch);
    create_host(env, class, runtime)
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

/// Replaces the showcase with the allowlisted local workspaces `space_ids_json` (a JSON array of
/// workspace IDs) under `<filesDir>/workspaces/workspace/local/`, and mounts the one that the
/// shell showed last, else the first. A database is created when absent.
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

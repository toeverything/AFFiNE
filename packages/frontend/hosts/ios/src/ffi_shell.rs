#![allow(unsafe_code)]

//! C-ABI entry points of the mobile shell's workspaces and links.

use std::{
    ffi::{CString, c_char},
    path::Path,
};

use affine_store::share_ingest::ShareIngestRequest;

use super::{
    editor_runtime::IosEditorRuntime,
    ffi::{AffineIosHost, c_str_opt},
    first_workspace::prepare_first_workspace,
};

/// Replaces the launch placeholder with the allowlisted local workspaces `space_ids_json` (a JSON array
/// of workspace IDs) under `<base_dir>/workspaces/workspace/local/`, and mounts the one that
/// the shell showed last, else the first. An empty list defers the local mount.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`; the
/// strings must be null or valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_mount_workspaces(
    host: *mut AffineIosHost,
    base_dir: *const c_char,
    space_ids_json: *const c_char,
    now_ms: i64,
) -> bool {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return false;
    };
    let (Some(base_dir), Some(ids)) = (unsafe { (c_str_opt(base_dir), c_str_opt(space_ids_json)) })
    else {
        return false;
    };
    let Ok(space_ids) = serde_json::from_str::<Vec<String>>(ids) else {
        return false;
    };
    let mounted = host.editor.borrow_mut().as_mut().is_some_and(|editor| {
        editor.mount_shell_workspaces(Path::new(base_dir), &space_ids, now_ms)
    });
    host.state.request_frame();
    mounted
}

/// Whether the shell has no cloud workspace, account, or in-progress sign-in.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_first_workspace_has_no_cloud_target(
    host: *mut AffineIosHost,
) -> bool {
    unsafe { host.as_mut() }.is_some_and(|host| {
        host.editor
            .borrow_mut()
            .as_mut()
            .is_some_and(IosEditorRuntime::first_workspace_has_no_cloud_target)
    })
}

/// The ID of the currently mounted local workspace. Free with `affine_ios_string_free`.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_mounted_local_workspace_id(
    host: *const AffineIosHost,
) -> *mut c_char {
    unsafe { host.as_ref() }
        .and_then(|host| {
            let editor = host.editor.borrow();
            let id = editor.as_ref()?.mounted_local_workspace_id()?;
            CString::new(id).ok()
        })
        .map_or(core::ptr::null_mut(), CString::into_raw)
}

/// Prepare the reserved first workspace on disk. Returns its first page ID, to be freed with
/// `affine_ios_string_free`, or null on failure. The host registers it before mounting it.
///
/// # Safety
/// Both strings must be null or valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_prepare_first_workspace(
    base_dir: *const c_char,
    space_id: *const c_char,
    now_ms: i64,
) -> *mut c_char {
    let (Some(base), Some(id)) = (unsafe { c_str_opt(base_dir) }, unsafe {
        c_str_opt(space_id)
    }) else {
        return core::ptr::null_mut();
    };
    prepare_first_workspace(Path::new(base), id, now_ms)
        .ok()
        .and_then(|id| CString::new(id).ok())
        .map_or(core::ptr::null_mut(), CString::into_raw)
}

/// Commits the shell's changes to the mounted workspace now; the shell also syncs them every
/// second. Returns the number of written rows (`0` without pending changes), or `-1` when no
/// workspace is mounted or the commit fails.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_flush_workspace(host: *mut AffineIosHost) -> i64 {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return -1;
    };
    host.editor
        .borrow_mut()
        .as_mut()
        .map_or(-1, IosEditorRuntime::flush_shell_workspace)
}

/// Frees the block search index of the shown workspace after a memory warning of the system.
/// The next block search builds it again. Returns `false` when no workspace is mounted or the
/// host is in use.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_release_memory(host: *mut AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return false;
    };
    // UIKit can send the warning from a nested run loop while the host is in use.
    host.editor.try_borrow_mut().is_ok_and(|mut editor| {
        editor
            .as_mut()
            .is_some_and(IosEditorRuntime::release_shell_memory)
    })
}

/// Writes one share inbox item (`request_json`, a `ShareIngestRequest`) to the local workspace
/// `space_id` while the shell shows it: the shell commits its edits, detaches the store, writes
/// the item, and mounts the workspace again. Returns the outcome as JSON, `{"error": ...}` when
/// the write failed, or null when the shell does not show `space_id`, so the caller writes the
/// item itself.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`; the
/// strings must be null or valid NUL-terminated UTF-8; `blob_ptr` must be valid for `blob_len`
/// reads when `blob_len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_ingest_share(
    host: *mut AffineIosHost,
    space_id: *const c_char,
    request_json: *const c_char,
    blob_ptr: *const u8,
    blob_len: usize,
) -> *mut c_char {
    let (Some(host), Some(space_id), Some(raw)) = (
        unsafe { host.as_mut() },
        unsafe { c_str_opt(space_id) },
        unsafe { c_str_opt(request_json) },
    ) else {
        return core::ptr::null_mut();
    };
    let Ok(request) = serde_json::from_str::<ShareIngestRequest>(raw) else {
        return core::ptr::null_mut();
    };
    let blob: &[u8] = if blob_ptr.is_null() || blob_len == 0 {
        &[]
    } else {
        // SAFETY: The caller guarantees `blob_len` readable bytes at `blob_ptr`.
        unsafe { core::slice::from_raw_parts(blob_ptr, blob_len) }
    };
    let written = host
        .editor
        .borrow_mut()
        .as_mut()
        .and_then(|editor| editor.ingest_share_into_shell(space_id, &request, blob));
    host.state.request_frame();
    let json = match written {
        None => return core::ptr::null_mut(),
        Some(Ok(outcome)) => serde_json::to_string(&outcome),
        Some(Err(error)) => serde_json::to_string(&serde_json::json!({ "error": error })),
    };
    json.ok()
        .and_then(|json| CString::new(json).ok())
        .map_or(core::ptr::null_mut(), CString::into_raw)
}

/// Opens an `affine://workspace/`, `affine://share/`, or `affine://invite/` link, or the same
/// path of a server, in the shell. Returns `false` for another URL. The URL is never logged.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`; `url`
/// must be null or valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_open_url(
    host: *mut AffineIosHost,
    url: *const c_char,
) -> bool {
    let (Some(host), Some(url)) = (unsafe { host.as_mut() }, unsafe { c_str_opt(url) }) else {
        return false;
    };
    let opened = host
        .editor
        .borrow_mut()
        .as_mut()
        .is_some_and(|editor| editor.open_shell_url(url));
    host.state.request_frame();
    opened
}

/// # Safety
/// `host` must be a live host or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_take_media_request(host: *const AffineIosHost) -> u32 {
    unsafe { host.as_ref() }
        .and_then(|host| {
            host.editor
                .borrow_mut()
                .as_mut()
                .map(IosEditorRuntime::take_native_media_request)
        })
        .unwrap_or(0)
}

/// # Safety
/// `host` must be a live host or null. Strings and the byte span must be readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_ingest_media(
    host: *const AffineIosHost,
    request: u32,
    filename: *const c_char,
    mime: *const c_char,
    bytes: *const u8,
    len: usize,
) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return false;
    };
    if len > affine_mobile::MAX_PICKED_MEDIA_BYTES || (len != 0 && bytes.is_null()) {
        return false;
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec()
    };
    let input = affine_client::PickedMediaInput {
        filename: (unsafe { c_str_opt(filename) })
            .unwrap_or_default()
            .to_owned(),
        mime_type: (unsafe { c_str_opt(mime) }).unwrap_or_default().to_owned(),
        bytes,
        dimensions: None,
        caption: String::new(),
    };
    let accepted = host
        .editor
        .borrow_mut()
        .as_mut()
        .is_some_and(|editor| editor.ingest_native_media(request, input));
    accepted
}

/// # Safety
/// `host` must be a live host or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_can_swipe_back(host: *const AffineIosHost) -> bool {
    unsafe { host.as_ref() }.is_some_and(|host| {
        host.editor
            .borrow()
            .as_ref()
            .is_some_and(IosEditorRuntime::shell_has_back_destination)
    })
}

/// # Safety
/// `host` must be a live host or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_take_shell_haptic(host: *const AffineIosHost) -> u8 {
    unsafe { host.as_ref() }
        .and_then(|host| {
            host.editor
                .borrow_mut()
                .as_mut()
                .map(IosEditorRuntime::take_shell_haptic)
        })
        .unwrap_or(0)
}

/// # Safety
/// `host` must be a live host or null. `json` must be a readable C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_apply_cloud_event(
    host: *const AffineIosHost,
    json: *const c_char,
) -> bool {
    let (Some(host), Some(json)) = (unsafe { host.as_ref() }, unsafe { c_str_opt(json) }) else {
        return false;
    };
    host.editor
        .borrow_mut()
        .as_mut()
        .is_some_and(|editor| editor.apply_native_cloud_event(json))
}

/// # Safety
/// The host must be live or null. Free the returned buffer with affine_ios_bytes_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_take_export(
    host: *const AffineIosHost,
) -> crate::ffi::AffineIosByteBuffer {
    unsafe { host.as_ref() }
        .and_then(|host| host.editor.borrow_mut().as_mut()?.take_native_export())
        .map(|payload| crate::ffi::AffineIosByteBuffer::from_vec(payload.into_host_bytes()))
        .unwrap_or_else(crate::ffi::AffineIosByteBuffer::empty)
}

/// # Safety
/// The host must be live or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_export_is_current(
    host: *const AffineIosHost,
    generation: u64,
) -> bool {
    unsafe { host.as_ref() }.is_some_and(|host| {
        host.editor
            .borrow()
            .as_ref()
            .is_some_and(|editor| editor.native_export_is_current(generation))
    })
}

/// # Safety
/// The host must be live or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_finish_export(
    host: *const AffineIosHost,
    generation: u64,
    outcome: i32,
) {
    if let Some(host) = unsafe { host.as_ref() }
        && let Some(editor) = host.editor.borrow_mut().as_mut()
    {
        editor.finish_native_export(generation, affine_mobile::ExportOutcome::from_host(outcome));
    }
}

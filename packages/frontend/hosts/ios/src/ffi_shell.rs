#![allow(unsafe_code)]

//! C-ABI entry points of the mobile shell.

use std::{
    ffi::{CString, c_char},
    path::Path,
};

use affine_store::share_ingest::ShareIngestRequest;
use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point, px};

use super::{
    editor_runtime::IosEditorRuntime,
    ffi::{AffineIosHost, c_str_opt},
    first_workspace::prepare_first_workspace,
};

/// The Page scroll position after one accessibility scroll, in points.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffineIosPageScroll {
    pub offset_y: f32,
    pub max_offset_y: f32,
}

/// Returns the Page scroll position when the offset changed. Each value is finite, and the
/// offsets are in `0..=max`.
fn page_scroll(before: Option<f32>, after: Option<(f32, f32)>) -> Option<AffineIosPageScroll> {
    let previous = before?;
    let (offset, max) = after?;
    if ![previous, offset, max]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    let max = max.max(0.0);
    let offset = offset.clamp(0.0, max);
    (previous.clamp(0.0, max) != offset).then_some(AffineIosPageScroll {
        offset_y: offset,
        max_offset_y: max,
    })
}

/// Send a vertical scroll to the shell at the given point in the canvas.
/// Return 0 for invalid input, 1 for dispatch, or 2 with the new Page scroll position.
///
/// # Safety
/// `host` must be a live host or null. `out_page` must be writable or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_accessibility_scroll(
    host: *mut AffineIosHost,
    x: f32,
    y: f32,
    delta_y: f32,
    out_page: *mut AffineIosPageScroll,
) -> i32 {
    if !x.is_finite() || !y.is_finite() || !delta_y.is_finite() || delta_y == 0.0 {
        return 0;
    }
    let Some(host) = (unsafe { host.as_mut() }) else {
        return 0;
    };
    let page = {
        let mut editor = host.editor.borrow_mut();
        let Some(editor) = editor
            .as_mut()
            .filter(|editor| editor.root.shell().is_some())
        else {
            return 0;
        };
        let page_position = || {
            editor.app.update(|cx| {
                let page = editor.root.editor(cx)?;
                let page = page.read(cx);
                Some((page.scroll_offset(), page.max_scroll_offset()))
            })
        };
        let before = page_position().map(|(offset, _)| offset);
        editor
            .window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ui::ScrollSource::Pointer,
            }));
        page_scroll(before, page_position())
    };
    super::ffi_editor::flush_text_input_changes(host);
    host.state.request_frame();
    let Some(page) = page else {
        return 1;
    };
    if let Some(out_page) = unsafe { out_page.as_mut() } {
        *out_page = page;
    }
    2
}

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

/// Return the number of distinct shell accessibility trees published. Return zero before publication.
///
/// # Safety
/// `host` must be null or live. Call on the host thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_accessibility_publish_count(
    host: *const AffineIosHost,
) -> u64 {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return 0;
    };
    host.editor
        .borrow()
        .as_ref()
        .map_or(0, IosEditorRuntime::shell_accessibility_publish_count)
}

#[cfg(test)]
mod tests {
    use std::ptr::null_mut;

    use super::{AffineIosPageScroll, affine_ios_host_shell_accessibility_scroll, page_scroll};
    use crate::{
        ffi::{affine_ios_host_create, affine_ios_host_destroy},
        ffi_editor::create_shell,
    };

    #[test]
    fn accessibility_scroll_rejects_invalid_inputs_without_writing_offset() {
        let bare = affine_ios_host_create(null_mut(), 390.0, 844.0, 1.0);
        let shell = unsafe {
            create_shell(
                null_mut(),
                390.0,
                844.0,
                1.0,
                c"en".as_ptr(),
                0,
                0,
                false,
                None,
            )
        };
        for (host, x, delta) in [
            (null_mut(), 100.0, -100.0),
            (bare, 100.0, -100.0),
            (shell, f32::NAN, -100.0),
            (shell, 100.0, 0.0),
        ] {
            let unwritten = AffineIosPageScroll {
                offset_y: -1.0,
                max_offset_y: -1.0,
            };
            let mut page = unwritten;
            let result = unsafe {
                affine_ios_host_shell_accessibility_scroll(host, x, 100.0, delta, &mut page)
            };
            assert_eq!(result, 0);
            assert_eq!(page, unwritten);
        }
        unsafe {
            affine_ios_host_destroy(shell);
            affine_ios_host_destroy(bare);
        }
    }

    #[test]
    fn page_scroll_reports_only_changed_finite_offsets_within_the_maximum() {
        let page = |offset_y, max_offset_y| AffineIosPageScroll {
            offset_y,
            max_offset_y,
        };
        for (before, after, expected) in [
            (Some(0.0), Some((720.0, 900.0)), Some(page(720.0, 900.0))),
            (Some(720.0), Some((960.0, 900.0)), Some(page(900.0, 900.0))),
            (Some(-4.0), Some((300.0, 900.0)), Some(page(300.0, 900.0))),
            (Some(300.0), Some((300.0, 900.0)), None),
            (Some(0.0), Some((-8.0, 900.0)), None),
            (Some(0.0), Some((40.0, -1.0)), None),
            (Some(0.0), Some((f32::NAN, 900.0)), None),
            (Some(0.0), Some((300.0, f32::INFINITY)), None),
            (Some(f32::NEG_INFINITY), Some((300.0, 900.0)), None),
            (None, Some((300.0, 900.0)), None),
            (Some(0.0), None, None),
        ] {
            assert_eq!(
                page_scroll(before, after),
                expected,
                "{before:?} -> {after:?}"
            );
        }
    }
}

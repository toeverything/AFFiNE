//! UTF-16 `UITextInput` and IME C-ABI entry points for `AffineIosHost`.

use crate::{AffineUtf16Range, ffi::AffineIosHost, selection::AffineSelectionHandleKind};

use super::flush_text_input_changes;

/// Returns the authoritative UTF-16 length of the currently focused editor block (`H-S1`).
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_utf16_len(host: *const AffineIosHost) -> usize {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return 0;
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        return editor.utf16_len();
    }
    host.state.utf16_text().len()
}

/// Copies the authoritative UTF-16 code units of the currently focused editor block into
/// `out_ptr` (up to `capacity` units) and returns the total UTF-16 length (`H-S1`).
///
/// # Safety
/// `host` must be null or a live pointer; `out_ptr` must be valid for `capacity` writes when non-null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_copy_utf16(
    host: *const AffineIosHost,
    out_ptr: *mut u16,
    capacity: usize,
) -> usize {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return 0;
    };
    let units = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.utf16_text()
    } else {
        host.state.utf16_text().to_vec()
    };
    if !out_ptr.is_null() && capacity > 0 && !units.is_empty() {
        let count = units.len().min(capacity);
        // SAFETY: Caller guarantees `out_ptr` points to `capacity` writable `u16` elements.
        unsafe {
            core::ptr::copy_nonoverlapping(units.as_ptr(), out_ptr, count);
        }
    }
    units.len()
}

/// # Safety
/// `host` must be null or a live pointer; `utf16_ptr` must be valid for `utf16_len` reads when non-zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_insert_text(
    host: *mut AffineIosHost,
    utf16_ptr: *const u16,
    utf16_len: usize,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let slice = if utf16_len == 0 || utf16_ptr.is_null() {
        &[]
    } else {
        // SAFETY: Caller guarantees `utf16_ptr` points to `utf16_len` initialized `u16`s.
        unsafe { core::slice::from_raw_parts(utf16_ptr, utf16_len) }
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.insert_text(slice);
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.selection_overlay_mut().clear();
        host.state.request_frame();
        return;
    }
    host.state.insert_text(slice);
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_delete_backward(host: *mut AffineIosHost) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.delete_backward();
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.selection_overlay_mut().clear();
        host.state.request_frame();
        return;
    }
    host.state.delete_backward();
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_delete_range(
    host: *mut AffineIosHost,
    range: AffineUtf16Range,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.delete_range(range);
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.selection_overlay_mut().clear();
        host.state.request_frame();
        return;
    }
    host.state.delete_range(range);
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_selected_range(
    host: *mut AffineIosHost,
    range: AffineUtf16Range,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.set_selected_range(range);
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        if range.length == 0
            && host.state.selection_overlay().active_drag_handle()
                == AffineSelectionHandleKind::None
        {
            host.state.selection_overlay_mut().clear();
        }
        host.state.request_frame();
        return;
    }
    host.state.set_selected_range(range);
}

/// # Safety
/// `host` must be null or a live pointer; `utf16_ptr` must be valid for `utf16_len` reads when non-zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_replace_range(
    host: *mut AffineIosHost,
    range: AffineUtf16Range,
    utf16_ptr: *const u16,
    utf16_len: usize,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let slice = if utf16_len == 0 || utf16_ptr.is_null() {
        &[]
    } else {
        // SAFETY: Caller guarantees `utf16_ptr` points to `utf16_len` initialized `u16`s.
        unsafe { core::slice::from_raw_parts(utf16_ptr, utf16_len) }
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.replace_range(range, slice);
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.selection_overlay_mut().clear();
        host.state.request_frame();
        return;
    }
    host.state.replace_range(range, slice);
}

/// # Safety
/// `host` must be null or a live pointer; `utf16_ptr` must be valid for `utf16_len` reads when non-zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_marked_text(
    host: *mut AffineIosHost,
    utf16_ptr: *const u16,
    utf16_len: usize,
    selected_range: AffineUtf16Range,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let slice = if utf16_len == 0 || utf16_ptr.is_null() {
        &[]
    } else {
        // SAFETY: Caller guarantees `utf16_ptr` points to `utf16_len` initialized `u16`s.
        unsafe { core::slice::from_raw_parts(utf16_ptr, utf16_len) }
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.set_marked_text(slice, selected_range);
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.request_frame();
        return;
    }
    host.state.set_marked_text(slice, selected_range);
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_unmark_text(host: *mut AffineIosHost) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let handled = if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.unmark_text();
        true
    } else {
        false
    };
    if handled {
        flush_text_input_changes(host);
        host.state.request_frame();
        return;
    }
    host.state.unmark_text();
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_selected_range(
    host: *const AffineIosHost,
) -> AffineUtf16Range {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return AffineUtf16Range::default();
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        return editor.selected_range();
    }
    host.state.selected_range()
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_marked_range(
    host: *const AffineIosHost,
) -> AffineUtf16Range {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return AffineUtf16Range {
            location: u32::MAX,
            length: 0,
        };
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        return editor.marked_range();
    }
    host.state.marked_range()
}

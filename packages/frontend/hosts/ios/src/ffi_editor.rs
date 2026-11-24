#![allow(unsafe_code)]

//! C-ABI entry points for the live GPU `PlaygroundView` mounted inside `AffineIosHost`.

use std::ffi::{CStr, CString, c_char, c_void};

use playground::{FormFactor, PlaygroundMode};

use super::{
    AffineUtf16Range, editor_runtime::IosEditorRuntime, ffi::AffineIosHost,
    shell_workspace::ShellLaunch,
};

/// Callback fired when the editor mutates text or selection (`H-S2`).
pub type AffineTextInputChangedCallback = extern "C" fn(u8, *mut c_void);

/// Callback fired when the editor opens a validated `http(s)://` external URL.
pub type AffineOpenUrlCallback = extern "C" fn(*const c_char, *mut c_void);

/// Flushes queued `TextInputStateChange` notifications after `host.editor` borrow has ended
/// so UIKit `UITextInputDelegate` callbacks can safely re-enter FFI queries without panicking.
pub(crate) fn flush_text_input_changes(host: &AffineIosHost) {
    let window = host
        .editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::window_handle);
    if let Some(window) = window {
        window.flush_text_input_changes();
    }
}

unsafe fn c_str_opt<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller guarantees `ptr` is a valid NUL-terminated C string.
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

/// Returns whether the live `PlaygroundView` is currently rendering in dark theme.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_is_dark_theme(host: *const AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return false;
    };
    host.editor
        .borrow()
        .as_ref()
        .is_some_and(IosEditorRuntime::is_dark_theme)
}

/// Switches the live `PlaygroundView` between light (`false`) and dark (`true`) themes.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_dark_theme(host: *mut AffineIosHost, dark: bool) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.set_dark_theme(dark);
    } else {
        host.state.request_frame();
    }
}

/// Returns the `CAMetalLayer *` owned by `MetalRenderer` on iOS, or null on non-iOS hosts.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_metal_layer(host: *const AffineIosHost) -> *mut c_void {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return core::ptr::null_mut();
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::metal_layer_ptr)
        .unwrap_or(core::ptr::null_mut())
}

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

/// Dispatches a UIKit touch event (`0=Started, 1=Moved, 2=Ended, 3=Cancelled`) into the GPU editor.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_touch_event(
    host: *mut AffineIosHost,
    touch_id: u64,
    phase: u8,
    x: f32,
    y: f32,
    timestamp_ms: u64,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.dispatch_touch_at(touch_id, phase, x, y, Some(timestamp_ms));
    }
    flush_text_input_changes(host);
    host.state.request_frame();
}

/// Dispatches a hardware keyboard or editor key event (`enter`, `backspace`, `left`, `right`,
/// `up`, `down`, `escape`, `tab`, etc.) into the GPU editor.
///
/// # Safety
/// `host` must be null or a live pointer; `key` and `key_char` must be null or valid C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_key_down(
    host: *mut AffineIosHost,
    key: *const c_char,
    key_char: *const c_char,
    shift: bool,
    cmd: bool,
    ctrl: bool,
    alt: bool,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let Some(key_str) = (unsafe { c_str_opt(key) }) else {
        return;
    };
    let char_str = unsafe { c_str_opt(key_char) };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.dispatch_key_down(key_str, char_str, shift, cmd, ctrl, alt);
    }
    flush_text_input_changes(host);
    host.state.request_frame();
}

/// Updates the host form factor (`0=Phone, 1=Tablet, 2=Desktop`) and applies Stage-1 defaults.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_form_factor(
    host: *mut AffineIosHost,
    form_factor: u8,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let ff = match form_factor {
        1 => FormFactor::Tablet,
        2 => FormFactor::Desktop,
        _ => FormFactor::Phone,
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.set_form_factor(ff);
    }
    flush_text_input_changes(host);
    host.state.request_frame();
}

/// Returns `true` when Edgeless authoring is gated read-only (`T1` Stage 1 on touch hosts).
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_edgeless_readonly(host: *const AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return true;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::edgeless_readonly)
        .unwrap_or(true)
}

/// Returns `true` when Database mutations are gated read-only (`T1` Stage 1 on touch hosts).
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_database_readonly(host: *const AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return true;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::database_readonly)
        .unwrap_or(true)
}

/// Switches the mounted editor between Page (`0`) and Edgeless (`1`) modes.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_mode(host: *mut AffineIosHost, mode: u8) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let next = if mode == 1 {
        PlaygroundMode::Edgeless
    } else {
        PlaygroundMode::Page
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.set_mode(next);
    }
    flush_text_input_changes(host);
    host.state.request_frame();
}

/// Registers an observer invoked when the editor changes text or selection (`H-S2`).
///
/// # Safety
/// `host` must be null or a live pointer; `user_data` must outlive the registration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_text_input_callback(
    host: *mut AffineIosHost,
    cb: Option<AffineTextInputChangedCallback>,
    user_data: *mut c_void,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let ud_addr = user_data as usize;
    if let Some(editor) = host.editor.borrow().as_ref() {
        let observer = cb.map(|func| {
            Box::new(move |change| {
                func(
                    IosEditorRuntime::change_kind_code(change),
                    ud_addr as *mut c_void,
                );
            }) as super::editor_platform::TextInputObserver
        });
        editor.set_text_input_observer(observer);
    }
}

/// Registers a host callback invoked when the editor opens a validated `http(s)://` URL.
///
/// # Safety
/// `host` must be null or a live pointer; `user_data` must outlive the registration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_set_open_url_callback(
    host: *mut AffineIosHost,
    cb: Option<AffineOpenUrlCallback>,
    user_data: *mut c_void,
) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    let ud_addr = user_data as usize;
    if let Some(editor) = host.editor.borrow().as_ref() {
        let observer = cb.map(|func| {
            Box::new(move |url: &str| {
                if let Ok(c_url) = std::ffi::CString::new(url) {
                    func(c_url.as_ptr(), ud_addr as *mut c_void);
                }
            }) as super::editor_platform::OpenUrlObserver
        });
        editor.set_open_url_observer(observer);
    }
}

/// Monotonic counter incremented on every editor `TextInputStateChange` notification (`H-S2`).
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_text_input_change_seq(host: *const AffineIosHost) -> u64 {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return 0;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::text_input_change_seq)
        .unwrap_or(0)
}

/// Whether the mounted editor currently wants the system software keyboard shown.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_wants_software_keyboard(
    host: *const AffineIosHost,
) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return false;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::wants_software_keyboard)
        .unwrap_or(false)
}

/// Atomically consumes any edge-triggered software-keyboard request emitted during the
/// latest touch/gesture (`Window::request_virtual_keyboard`).
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_take_software_keyboard_request(
    host: *mut AffineIosHost,
) -> bool {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return false;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::take_software_keyboard_request)
        .unwrap_or(false)
}

/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_wants_code_input(host: *const AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return false;
    };
    host.editor
        .borrow()
        .as_ref()
        .map(IosEditorRuntime::wants_code_input)
        .unwrap_or(false)
}

/// Replaces the mounted document with an empty single-paragraph page and focuses it.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_reset_empty_doc(host: *mut AffineIosHost) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.reset_empty_document();
    }
    flush_text_input_changes(host);
    host.state.request_frame();
}

/// Reloads the built-in BlockSuite showcase document into the mounted GPU editor.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_load_showcase_doc(host: *mut AffineIosHost) {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return;
    };
    if let Some(editor) = host.editor.borrow_mut().as_mut() {
        editor.load_showcase_document();
    }
    flush_text_input_changes(host);
    host.state.request_frame();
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
                == super::selection::AffineSelectionHandleKind::None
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

/// Creates a host whose root view is the mobile product shell (4-TabBar `Home`, `Explorer`,
/// `Journals`, `Search`, `Settings`, and the `Page` route with its embedded editor).
///
/// The shell shows the showcase workspaces until `affine_ios_host_shell_mount_workspaces`
/// mounts a local workspace. `language_tag` is a BCP 47 tag (null means English),
/// `now_ms` is Unix epoch milliseconds, and `utc_offset_minutes` sets the local date.
///
/// # Safety
/// `language_tag` must be null or a valid NUL-terminated UTF-8 string.
#[cfg(feature = "entry")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_create_shell(
    metal_layer: *mut c_void,
    width_pt: f32,
    height_pt: f32,
    scale_factor: f32,
    language_tag: *const c_char,
    now_ms: i64,
    utc_offset_minutes: i32,
    dark: bool,
) -> *mut AffineIosHost {
    unsafe {
        create_shell(
            metal_layer,
            width_pt,
            height_pt,
            scale_factor,
            language_tag,
            now_ms,
            utc_offset_minutes,
            dark,
            None,
        )
    }
}

/// Creates the host of `affine_ios_host_create_shell` and runs `configure` on the new shell.
///
/// # Safety
/// `language_tag` must be null or a valid NUL-terminated UTF-8 string.
pub unsafe fn create_shell(
    metal_layer: *mut c_void,
    width_pt: f32,
    height_pt: f32,
    scale_factor: f32,
    language_tag: *const c_char,
    now_ms: i64,
    utc_offset_minutes: i32,
    dark: bool,
    configure: Option<affine_mobile::ShellConfigure>,
) -> *mut AffineIosHost {
    super::audio::install_playback_host();
    let tag = unsafe { c_str_opt(language_tag) }.unwrap_or("en");
    let mut launch = ShellLaunch::new(tag, now_ms, utc_offset_minutes, dark);
    launch.configure = configure;
    let editor = IosEditorRuntime::new_shell(
        width_pt,
        height_pt,
        scale_factor,
        FormFactor::Phone,
        &launch,
    );
    AffineIosHost::into_raw(metal_layer, width_pt, height_pt, scale_factor, editor)
}

/// Returns the shell route: `0` bare editor root, `1` Home, `2` Explorer, `3` Journals,
/// `4` Search, `5` Page, `6` Settings.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_route(host: *const AffineIosHost) -> u8 {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return 0;
    };
    host.editor
        .borrow()
        .as_ref()
        .map_or(0, IosEditorRuntime::shell_route)
}

/// Run the platform back action. Close a sheet or step back through the route history.
/// Return `false` at the root route.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_handle_back(host: *mut AffineIosHost) -> bool {
    let Some(host) = (unsafe { host.as_mut() }) else {
        return false;
    };
    let handled = host
        .editor
        .borrow_mut()
        .as_mut()
        .is_some_and(IosEditorRuntime::handle_back);
    if handled {
        flush_text_input_changes(host);
        host.state.request_frame();
    }
    handled
}

/// Returns the shell's latest accessibility tree as JSON (`rootId`, `nodes` with `bounds` in
/// points), or null before the first frame. Free with `affine_ios_string_free`.
///
/// # Safety
/// `host` must be null or a live pointer returned by `affine_ios_host_create_shell`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_accessibility_json(
    host: *const AffineIosHost,
) -> *mut c_char {
    let Some(host) = (unsafe { host.as_ref() }) else {
        return core::ptr::null_mut();
    };
    host.editor
        .borrow()
        .as_ref()
        .and_then(IosEditorRuntime::shell_accessibility_json)
        .and_then(|json| CString::new(json).ok())
        .map_or(core::ptr::null_mut(), CString::into_raw)
}

/// Focus or activate a shell control. Return 1 if handled, 0 if refused, or -1 if host-owned.
///
/// # Safety
/// Call on the host thread. `host` must be null or live.
/// `node_id` must be null or point to a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn affine_ios_host_shell_perform_accessibility_action(
    host: *mut AffineIosHost,
    node_id: *const c_char,
    focus: bool,
) -> i32 {
    let (Some(host), Some(node_id)) = (unsafe { host.as_mut() }, unsafe { c_str_opt(node_id) })
    else {
        return 0;
    };
    let result = host.editor.borrow_mut().as_mut().map_or(0, |editor| {
        editor.shell_perform_accessibility_action(node_id, focus)
    });
    if result == 1 {
        flush_text_input_changes(host);
        host.state.request_frame();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::{
        affine_ios_host_create, affine_ios_host_destroy, affine_ios_host_render_frame,
        affine_ios_string_free,
    };
    use crate::ffi_shell::affine_ios_host_shell_accessibility_publish_count;

    #[test]
    fn shell_accessibility_ffi_focus_activate_refuse_delegate_and_validate_input() {
        let settings = c"mobile.home.settings_btn";
        let back = c"mobile.settings.back_btn";
        let appearance = c"mobile.settings.row.appearance";
        let perform = |host, id: &CStr, focus| unsafe {
            affine_ios_host_shell_perform_accessibility_action(host, id.as_ptr(), focus)
        };
        assert_eq!(perform(core::ptr::null_mut(), settings, false), 0);
        let bare = affine_ios_host_create(core::ptr::null_mut(), 390.0, 844.0, 3.0);
        assert_eq!(perform(bare, settings, false), 0);
        assert_eq!(
            unsafe { affine_ios_host_shell_accessibility_publish_count(bare) },
            0
        );
        unsafe { affine_ios_host_destroy(bare) };

        let host = unsafe {
            create_shell(
                core::ptr::null_mut(),
                390.0,
                844.0,
                3.0,
                c"en-US".as_ptr(),
                1_764_000_000_000,
                0,
                false,
                None,
            )
        };
        let frame = |time| unsafe {
            affine_ios_host_render_frame(host, time);
            let json = affine_ios_host_shell_accessibility_json(host);
            assert!(!json.is_null());
            let tree: affine_client::AccessibilityTree =
                serde_json::from_slice(CStr::from_ptr(json).to_bytes()).expect("shell tree");
            affine_ios_string_free(json);
            tree
        };
        unsafe {
            assert_eq!(
                affine_ios_host_shell_perform_accessibility_action(host, core::ptr::null(), false),
                0
            );
            let invalid = [0xff_u8, 0];
            assert_eq!(
                affine_ios_host_shell_perform_accessibility_action(
                    host,
                    invalid.as_ptr().cast(),
                    false
                ),
                0
            );
        }
        let _ = frame(0.1);
        for (id, focus, expected) in [
            (c"", false, 0),
            (c"unknown.id", false, 0),
            (appearance, false, 0),
            (settings, false, -1),
            (settings, true, -1),
        ] {
            assert_eq!(perform(host, id, focus), expected, "{id:?}");
        }
        let center = frame(0.2).nodes[settings.to_str().unwrap()].bounds;
        let x = center.x + center.width / 2.0;
        let y = center.y + center.height / 2.0;
        unsafe {
            affine_ios_host_touch_event(host, 1, 0, x, y, 250);
            affine_ios_host_touch_event(host, 1, 2, x, y, 266);
        }
        let _ = frame(0.3);
        assert_eq!(unsafe { affine_ios_host_shell_route(host) }, 6);
        assert_eq!(perform(host, back, false), -1);
        let before_focus = unsafe { affine_ios_host_shell_accessibility_publish_count(host) };
        assert_eq!(perform(host, appearance, true), 1);
        let tree = frame(0.4);
        assert!(unsafe { affine_ios_host_shell_accessibility_publish_count(host) } > before_focus);
        let id = appearance.to_str().unwrap();
        assert!(tree.nodes[id].focused);
        let value_before = tree.nodes[id].value.clone();
        assert_eq!(perform(host, appearance, false), 1);
        assert_ne!(frame(0.5).nodes[id].value, value_before);
        assert!(unsafe { affine_ios_host_handle_back(host) });
        assert_eq!(perform(host, appearance, false), 0);
        unsafe { affine_ios_host_destroy(host) };
    }
}

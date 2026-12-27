//! Mobile product shell lifecycle, navigation, and accessibility C-ABI entry points.

use std::ffi::{CString, c_char, c_void};

use playground::FormFactor;

use crate::{
    audio::install_playback_host, editor_runtime::IosEditorRuntime, ffi::AffineIosHost,
    shell_workspace::ShellLaunch,
};

use super::{c_str_opt, flush_text_input_changes};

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
    install_playback_host();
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

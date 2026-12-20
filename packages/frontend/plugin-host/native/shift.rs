// One snapshot of the Shift modifier at launch. No input event monitoring.
#[cfg(target_os = "windows")]
fn held() -> bool {
  #[link(name = "user32")]
  unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
  }
  // VK_SHIFT, high bit = currently down.
  unsafe { GetAsyncKeyState(0x10) < 0 }
}

#[cfg(target_os = "macos")]
fn held() -> bool {
  #[link(name = "CoreGraphics", kind = "framework")]
  unsafe extern "C" {
    fn CGEventSourceFlagsState(state: i32) -> u64;
  }
  // Combined session state, kCGEventFlagMaskShift.
  unsafe { CGEventSourceFlagsState(0) & 0x20000 != 0 }
}

#[cfg(target_os = "linux")]
fn held() -> bool {
  use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
  type Display = *mut c_void;
  #[link(name = "X11")]
  unsafe extern "C" {
    fn XOpenDisplay(name: *const c_char) -> Display;
    fn XDefaultRootWindow(display: Display) -> c_ulong;
    fn XQueryPointer(
      display: Display,
      window: c_ulong,
      root: *mut c_ulong,
      child: *mut c_ulong,
      root_x: *mut c_int,
      root_y: *mut c_int,
      win_x: *mut c_int,
      win_y: *mut c_int,
      mask: *mut c_uint,
    ) -> c_int;
    fn XCloseDisplay(display: Display) -> c_int;
  }
  // Native Wayland without XWayland falls back to the renderer or command line.
  unsafe {
    let display = XOpenDisplay(std::ptr::null());
    if display.is_null() {
      return false;
    }
    let (mut root, mut child, mut x, mut y, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0, 0, 0);
    XQueryPointer(
      display,
      XDefaultRootWindow(display),
      &mut root,
      &mut child,
      &mut x,
      &mut y,
      &mut wx,
      &mut wy,
      &mut mask,
    );
    XCloseDisplay(display);
    mask & 1 != 0
  }
}

fn main() {
  if held() {
    println!("shift");
  }
}

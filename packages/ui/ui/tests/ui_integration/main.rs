//! Integration tests for `ui` in a single test binary.

mod line_layout_bidi;
mod motion_curves;
#[cfg(not(target_family = "wasm"))]
mod platform_scheduler;
#[cfg(target_os = "linux")]
mod system_font_fallback;
mod taffy_layout;
mod touch_gestures;
mod ui_primitives;

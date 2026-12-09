//! Harness integration tests for `ui` in a single test binary.

#![cfg(feature = "harness")]

#[cfg(target_os = "macos")]
mod apple_coretext_zero_ink;
mod atlas_uv_clamp;
#[cfg(not(target_family = "wasm"))]
mod bidi_multiline_controls;
mod snapshot_scroll_range;
mod touch_dispatch;

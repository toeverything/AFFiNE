//! Harness integration tests for `ui` in a single test binary.

#![cfg(feature = "harness")]

#[cfg(not(target_family = "wasm"))]
mod bidi_multiline_controls;
mod snapshot_scroll_range;
mod touch_dispatch;

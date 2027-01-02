//! Harness integration tests for `ui` in a single test binary.

#![cfg(feature = "harness")]

#[cfg(target_os = "macos")]
mod apple_coretext_zero_ink;
mod atlas_uv_clamp;
#[cfg(not(target_family = "wasm"))]
mod bidi_multiline_controls;
#[cfg(not(target_family = "wasm"))]
mod draw_text_input_focus;
#[cfg(not(target_family = "wasm"))]
mod frame_probe;
mod hover_click_dispatch;
mod local_clip_pixels;
#[cfg(not(target_family = "wasm"))]
mod pending_tooltip_cancellation;
#[cfg(not(target_family = "wasm"))]
mod reduce_motion_and_image_drop;
#[cfg(not(target_family = "wasm"))]
mod root_fallback_and_rank;
#[cfg(not(target_family = "wasm"))]
mod shadow_blur_sigma;
mod snapshot_scroll_range;
mod touch_dispatch;
mod track_focus_modifiers;
mod truncation_reuse_parity;

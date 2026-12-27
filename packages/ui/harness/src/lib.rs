//! Headless screenshot scripts and side-by-side image comparison.
//!
//! [`script`] runs a declarative [`ShotBatch`] (clicks, drags, scrolls, keys,
//! text input, IME preedit, clock steps, element dumps and screenshots) against
//! one window of a [`ui::HeadlessPlatform`]. An app harness opens its own view
//! and gives the runner a [`ShotTarget`] through [`ShotHost`].
//!
//! [`compare`] puts two screenshots side by side on the CPU, with labels, size
//! notes and an optional pixel difference panel, and stacks pairs into one
//! image with no GPU texture size limit.
//!
//! [`trace`] profiles a harness run: spans, frames, and facts go to a Perfetto
//! JSON file and to Parquet tables ([`parquet_v1`]). [`alloc`] counts heap
//! allocations once a binary expands [`install_counting_allocator!`].
//!
//! The crate compiles to nothing on `wasm32`.

#![forbid(unsafe_code)]

#[cfg(not(target_family = "wasm"))]
pub mod alloc;
#[cfg(not(target_family = "wasm"))]
pub mod compare;
#[cfg(not(target_family = "wasm"))]
pub mod parquet_v1;
#[cfg(not(target_family = "wasm"))]
mod perfetto;
#[cfg(not(target_family = "wasm"))]
pub mod script;
#[cfg(not(target_family = "wasm"))]
mod script_steps;
#[cfg(not(target_family = "wasm"))]
pub mod trace;

#[cfg(not(target_family = "wasm"))]
pub use compare::run_compare_cli;
#[cfg(not(target_family = "wasm"))]
pub use script::{
    DumpFields, ShotBatch, ShotConfig, ShotHost, ShotStep, ShotTarget, capture_png, run_shot_cli,
    run_steps,
};

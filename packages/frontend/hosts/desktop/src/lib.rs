//! Native desktop composition root of AFFiNE.
//!
//! It opens one AppKit window with the `affine-desktop` shell over local workspaces that
//! `affine-store` keeps in SQLite, and routes `affine://` links into the shell.

#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

pub mod compat_electron_storage;
pub mod deep_link;
pub mod launch;
pub mod local_host;
pub mod platform;
pub mod session_pool;

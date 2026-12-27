//! Native desktop composition root of AFFiNE.
//!
//! It opens one AppKit window with the `affine-desktop` shell over local workspaces that
//! `affine-store` keeps in SQLite, gives each window the cloud accounts of the process, and
//! routes `affine://` links into the shell.

#![deny(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

pub mod backup_archive;
pub mod cloud;
pub mod compat_electron_storage;
pub mod deep_link;
pub mod launch;
pub mod local_host;
pub mod platform;
#[cfg(any(target_os = "macos", test))]
mod quit;
mod search;
pub mod session_pool;

/// `true` when this build has the default `affine-desktop` binary (`entry` feature). An app
/// root that builds without it has its own binary and calls `platform::run`.
pub const DEFAULT_ENTRY: bool = cfg!(feature = "entry");

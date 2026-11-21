//! Integration tests for `affine-client` in a single test binary.

#![cfg(not(target_family = "wasm"))]

mod blob_install_peak;
#[cfg(feature = "cloud-sync")]
mod history_revert_kernel;
mod seeded_linked_doc_persistence;

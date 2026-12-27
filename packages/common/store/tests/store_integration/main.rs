//! SQLite integration tests for `affine-store` in a single test binary.

#![cfg(not(target_family = "wasm"))]

mod sqlite_scoped_receipts_and_quarantine;
mod sqlite_wal_blobs;

//! End-to-end integration tests for the pure-Rust mobile shell, embedded `PlaygroundView`,
//! SQLite WAL persistence bridge, and host sync tick.

mod crdt_media;
mod editor_interaction;
#[cfg(not(target_family = "wasm"))]
mod remote_delete;
mod sqlite_bridge;
#[cfg(not(target_family = "wasm"))]
mod sqlite_database_backlinks;
mod sqlite_doc_properties;
mod sqlite_doc_tags;
mod sqlite_lifecycle;
#[cfg(not(target_family = "wasm"))]
mod sqlite_sync_tick;

pub(crate) fn minimal_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

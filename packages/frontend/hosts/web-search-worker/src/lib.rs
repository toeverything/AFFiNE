//! The block search Web Worker of Web Desktop.
//!
//! `hosts/web/desktop/search-worker.js` reads the IndexedDB store of a workspace and gives the
//! documents to this module, which keeps one block index for each open store. The module does
//! no I/O and reads no clock.
//!
//! The exports are the linear-memory ABI of the preview workers: the host calls `prepare(len)`
//! and writes one request frame `[opcode, ...payload]` into the returned buffer, then calls
//! `invoke()` and reads `invoke()` bytes at `output_ptr()`. The response starts with `0x01` and
//! the payload on success, or `0x00` and UTF-8 error text on failure. Rust only gives out the
//! addresses of its own buffers and never reads an address from the host.

#![forbid(unsafe_code)]

mod frame;
mod workspace;

use std::{cell::RefCell, collections::BTreeMap};

use wasm_bindgen::prelude::*;

use crate::{
    frame::{Reader, Writer},
    workspace::{Plan, Workspace},
};

/// Largest request frame that `prepare` accepts: the frames of one document, or an index.
const MAX_REQUEST_BYTES: u32 = 256 * 1024 * 1024;
/// Buffers larger than this go back to the allocator after each request.
const RETAINED_BUFFER_BYTES: usize = 1024 * 1024;

/// `key, workspace ID, checkpoint` → `loaded: u8`. Replaces an open index of `key`.
const OPCODE_OPEN: u8 = 1;
/// `key, stamp, frames` → nothing. The root document of the workspace.
const OPCODE_ROOT: u8 = 2;
/// `key, count, (doc ID, stamp)…` → `0, root stamp` or `1, removed, count, (doc ID, stamp)…`.
const OPCODE_PLAN: u8 = 3;
/// `key, doc ID, stamp, frames` → `blocks: u32`.
const OPCODE_INDEX: u8 = 4;
/// `key, query` → `count, (doc ID, block ID, parts, (matched: u8, text)…)…`.
const OPCODE_SEARCH: u8 = 5;
/// `key` → `0` when nothing changed, or `1, sequence: u64, bytes`.
const OPCODE_CHECKPOINT: u8 = 6;
/// `key, sequence: u64` → nothing.
const OPCODE_PERSISTED: u8 = 7;
/// `key` → nothing. Drops the index of `key`.
const OPCODE_CLOSE: u8 = 8;

#[derive(Default)]
struct WorkerState {
    /// The open indexes by store key (the IndexedDB database name).
    workspaces: BTreeMap<String, Workspace>,
    input: Vec<u8>,
    output: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<WorkerState> = RefCell::default();
}

impl WorkerState {
    fn workspace(&mut self, key: &str) -> Result<&mut Workspace, String> {
        self.workspaces
            .get_mut(key)
            .ok_or_else(|| format!("no open index for {key}"))
    }

    fn dispatch(&mut self, request: &[u8]) -> Result<Vec<u8>, String> {
        let (&opcode, payload) = request.split_first().ok_or("empty request frame")?;
        let mut input = Reader::new(payload);
        let mut out = Writer::default();
        out.u8(1);
        let key = input.str()?;
        match opcode {
            OPCODE_OPEN => {
                let id = input.str()?;
                let (workspace, loaded) = Workspace::open(id, input.bytes()?)?;
                self.workspaces.insert(key.to_owned(), workspace);
                out.u8(u8::from(loaded));
            }
            OPCODE_ROOT => {
                let stamp = input.i64()?;
                let frames = input.frames()?;
                self.workspace(key)?.set_root(stamp, &frames);
            }
            OPCODE_PLAN => {
                let clocks = (0..input.u32()?)
                    .map(|_| Ok((input.str()?.to_owned(), input.i64()?)))
                    .collect::<Result<BTreeMap<_, _>, String>>()?;
                match self.workspace(key)?.plan(&clocks)? {
                    Plan::Root(stamp) => {
                        out.u8(0);
                        out.i64(stamp);
                    }
                    Plan::Pages { removed, changed } => {
                        out.u8(1);
                        out.len(removed);
                        out.len(changed.len());
                        for (doc_id, stamp) in &changed {
                            out.str(doc_id);
                            out.i64(*stamp);
                        }
                    }
                }
            }
            OPCODE_INDEX => {
                let doc_id = input.str()?;
                let stamp = input.i64()?;
                let frames = input.frames()?;
                let blocks = self.workspace(key)?.index_doc(doc_id, stamp, &frames)?;
                out.len(blocks);
            }
            OPCODE_SEARCH => {
                let query = input.str()?;
                let hits = self.workspace(key)?.search(query)?;
                out.len(hits.len());
                for hit in &hits {
                    out.str(&hit.doc_id);
                    out.str(&hit.block_id);
                    out.len(hit.snippet.len());
                    for part in &hit.snippet {
                        out.u8(u8::from(part.matched));
                        out.str(&part.text);
                    }
                }
            }
            OPCODE_CHECKPOINT => match self.workspace(key)?.checkpoint()? {
                None => out.u8(0),
                Some((sequence, bytes)) => {
                    out.u8(1);
                    out.u64(sequence);
                    out.bytes(&bytes);
                }
            },
            OPCODE_PERSISTED => {
                let sequence = input.u64()?;
                self.workspace(key)?.mark_persisted(sequence);
            }
            OPCODE_CLOSE => {
                self.workspaces.remove(key);
            }
            other => return Err(format!("unknown worker opcode {other}")),
        }
        Ok(out.bytes)
    }
}

/// Sizes the request buffer to `len` bytes and returns its address in linear memory.
/// Returns `0` when `len` is larger than the request limit.
#[wasm_bindgen(js_name = prepare)]
pub fn search_worker_prepare(len: u32) -> u32 {
    if len > MAX_REQUEST_BYTES {
        return 0;
    }
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        if state.output.capacity() > RETAINED_BUFFER_BYTES {
            state.output = Vec::new();
        } else {
            state.output.clear();
        }
        state.input.clear();
        state.input.resize(len as usize, 0);
        state.input.as_ptr() as usize as u32
    })
}

/// Runs the request frame that the host wrote after `prepare` and returns the length of the
/// response frame.
#[wasm_bindgen(js_name = invoke)]
pub fn search_worker_invoke() -> u32 {
    STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let request = std::mem::take(&mut state.input);
        let response = state.dispatch(&request).unwrap_or_else(|error| {
            let mut frame = Vec::with_capacity(1 + error.len());
            frame.push(0);
            frame.extend_from_slice(error.as_bytes());
            frame
        });
        if request.capacity() <= RETAINED_BUFFER_BYTES {
            state.input = request;
            state.input.clear();
        }
        state.output = response;
        state.output.len() as u32
    })
}

/// Returns the address of the response frame of the last `invoke` in linear memory.
#[wasm_bindgen(js_name = output_ptr)]
pub fn search_worker_output_ptr() -> u32 {
    STATE.with(|cell| cell.borrow().output.as_ptr() as usize as u32)
}

#[cfg(test)]
mod tests;

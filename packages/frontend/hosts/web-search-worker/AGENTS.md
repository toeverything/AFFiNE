# Working in `packages/frontend/hosts/web-search-worker/` (for agents)

`affine-web-search-worker` is the Wasm module of the Web Desktop block search worker (`search-worker.wasm`).
`packages/frontend/hosts/web/desktop/search-worker.js` runs it in a module Web Worker.

## Hard boundaries

- Depend only on `affine-block-search` (`extract`, `index`, `pinyin`) and `blocksuite-playground-doc` (no default features). `scripts/check-invariants.sh` rejects every other workspace edge and checks with `cargo tree` that the Wasm build has no UI, shell, client, or store crate, and no `jieba-rs`, `zstd-sys`, or `include-flate`.
- Keep `#![forbid(unsafe_code)]`. The module does no I/O, reads no clock, and starts no thread: the worker script reads IndexedDB and gives it the documents.
- Export only the linear-memory ABI of the preview workers (`memory`, `prepare(len) -> ptr`, `invoke() -> len`, `output_ptr() -> ptr`). `hosts/web/src/wasm-scalar-rpc.js` calls it through a raw `WebAssembly.instantiate`, without `wasm-bindgen` glue. Keep the opcodes and fields of `src/lib.rs` and `src/frame.rs` equal to `createWasmIndexPort` in `search-worker.js`.
- Keep one index for each store database name. Follow the plan of the native `WorkspaceBlockIndex::reconcile`: the pages of the root document outside the trash, read again when their clock differs from the indexed stamp. A page without a clock has the stamp `i64::MIN`.
- Keep this crate in `members` and out of `default-members` of `packages/frontend/Cargo.toml`.

## Build and size

Build the worker with the preview worker profile and the `simd128` target feature, as CI does, and optimize it with Binaryen. CI fails when the gzip-9 size of `search-worker.wasm` is above 720 KiB (737,280 bytes). The module keeps `pinyin`, `checkpoint-zstd`, and `searchable_blocks`, and only the first search loads it.

```sh
CARGO_ENCODED_RUSTFLAGS="-Ctarget-feature=+simd128" cargo rustc --locked --profile wasm-worker-size -p affine-web-search-worker --lib --crate-type cdylib --target wasm32-unknown-unknown
wasm-opt -Oz --reorder-functions-by-name --strip-debug --strip-producers --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals --enable-simd \
  target/wasm32-unknown-unknown/wasm-worker-size/affine_web_search_worker.wasm -o search-worker.wasm
```

## Verification

Run from `packages/frontend/`:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-web-search-worker
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p affine-web-search-worker --all-targets -- -D warnings
./scripts/check-invariants.sh
```

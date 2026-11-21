# Working in `packages/frontend/block-search/` (for agents)

`packages/frontend/block-search/` (`affine-block-search`) holds the block search data types, the text extraction of a page, and the in-memory block index.
This crate belongs to the client Cargo workspace rooted at `packages/frontend/Cargo.toml`.

## Domain boundaries and invariants

- Keep `#![forbid(unsafe_code)]` at the crate root.
- The crate has no UI, no I/O, no threads, and no clock. It depends only on `blocksuite-playground-doc` (feature `extract`) and `memory-indexer` (feature `index`). `scripts/check-invariants.sh` rejects every other workspace edge.
- The default features give only `BlockSearchHit`, `SnippetPart`, and `BLOCK_SEARCH_LIMIT`, with no dependency.
- `extract::searchable_blocks` is the only function that decides which block text is searchable. When its result for the same page changes, increase `index::EXTRACT_REVISION`. The revision is part of the text field name, so an index file of another revision does not load.
- Keep `memory-indexer` at `default-features = false` with `checkpoint-zstd`. Enable `memory-indexer/pinyin` only through the optional `pinyin` feature, which stays off by default. Never enable `chinese-jieba`: it adds a C toolchain dependency. `scripts/check-invariants.sh` rejects `jieba-rs`, `zstd-sys`, and `include-flate` in the dependency tree, and rejects `pinyin` under `--features index` alone.
- Each workspace has a `BlockIndex` of its own. The schema has no workspace field.
- An indexed page is one marker record (ID `<doc>`, with the page stamp) and one record for each block (ID `<doc>\0<block>`). A page changes only through `BlockIndex::replace_doc` and `BlockIndex::remove_doc`, each one atomic index change.
- Highlight spans are UTF-8 byte offsets (`PositionEncoding::Bytes`). `snippet_from_highlights` cuts only at character boundaries.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-block-search --all-features
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p affine-block-search --all-features --all-targets -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-block-search --features extract --target wasm32-unknown-unknown
./scripts/check-invariants.sh
```

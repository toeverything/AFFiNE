# Working in `packages/common/store/` (for agents)

`packages/common/store/` (`affine-store`) holds client storage, CRDT metadata, and protocol-neutral remote domain types.
This directory belongs to the client Cargo workspace rooted at `packages/frontend/Cargo.toml`.

## Domain boundaries and invariants

- Keep `#![forbid(unsafe_code)]` at the crate root.
  Never depend on `ui`, `wgpu`, `objc2`, or `web-sys` rendering types.

- Keep `rust-toolchain.toml` (`1.98.1` with `wasm32-unknown-unknown`) and `rustfmt.toml` (`edition = "2024"`) byte-identical to `packages/frontend/`.

- Do not add `package.json` or a standalone `Cargo.lock` to this directory.

- Do not enable `sqlx` `macros`.
  Do not depend on `packages/frontend/native/schema` across workspaces.

- This crate is the sole writer for AFFiNE root workspace metadata (`meta.pages` and `spaces[pageId]`) and workspace SQLite/IndexedDB tables.
  It exposes `WorkspaceDirectory` as a store-domain query and mutation service, and does not define editor port traits.
  It defines account scopes, typed document routes, and commit receipts. Cloud wire codecs belong in `affine-compat-v027`.
  When recovering an existing workspace via `WorkspaceDb::from_root_update_v1`, pass all persisted `db$*` table updates (including `db$docProperties` when present) at construction time; tables omitted from `initial_db_tables` are treated as confirmed absent on disk.

- Keep SQLite schema migrations frozen at the `0.27.5` five-step contract and share `<spaceId>.db` in place with legacy clients.
  Keep all five migration SQL strings byte-identical to `packages/frontend/native/schema/src/lib.rs`.
  Isolate cloud watermarks, durable contiguous `LocalSeq` receipt ledgers, and encrypted revocation quarantine envelopes inside `peer_clocks` via canonical `AccountScope` peer keys (`acct:v1:...`, `receipt:v1:...`, `quarantine:v1:...`) without adding tables or columns.

- `SqliteDocStorage::open_live_reader` reads a database that another connection writes: one connection, `read_only`, not `immutable`, with `PRAGMA query_only = ON`.
  `get_live_doc_readonly` reads the snapshot, the updates, and the delete tombstone of a document in one read transaction and awaits nothing else in it.
  An open live reader can keep the WAL from a full checkpoint, so close it before the last checkpoint of a workspace.

- Never scan a workspace directory for `*.db` files to discover local workspaces.
  Open only explicit allowlisted workspace identifiers.

- Never call system wall clocks (`SystemTime::now`, `Instant::now`, `Zoned::now`, `Timestamp::now`).
  Pass explicit timestamps or a `Clock` implementation.

- Keep every `.rs` file at or below 800 non-test lines and follow the module rules in `blocksuite/crates/AGENTS.md`.
  Keep both native and `wasm32-unknown-unknown` builds clean.

## Verification

Run commands inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo fmt --all -- --check
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked --workspace --all-targets --features harness -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-store --no-default-features --target wasm32-unknown-unknown
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-store
./scripts/check-invariants.sh
```

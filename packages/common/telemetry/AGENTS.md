# Working in `packages/common/telemetry/` (for agents)

`packages/common/telemetry/` (`telemetry`) collects product facts, performance facts, audit facts, and frame timings for the client.
This directory belongs to the client Cargo workspace rooted at `packages/frontend/Cargo.toml`.

## Invariants

- Keep `#![forbid(unsafe_code)]` at the crate root. Keep zero dependencies: no crates.io crate, no workspace crate, and no `proc-macro` crate (`ALLOWED_DEPS["packages/common/telemetry"] = set()`). Fact types come from the `define_fact!` declarative macro.
- Keep the crate domain neutral. It has no endpoints, accounts, billing, or product rules. App roots install their sinks, processors, and redactors through `telemetry::install`.
- `blocksuite/crates/doc`, `packages/frontend/block-search`, and `packages/frontend/hosts/web-search-worker` never depend on this crate. `packages/frontend/scripts/check-invariants.sh` rejects `telemetry` in the dependency tree of the search worker.
- Never call a system clock. The host injects a `TelemetryClock`.
- Never start a thread on `wasm32`. On `wasm32` the host calls `drain_batch` from an idle callback or a worker.
- Without a pipeline, an emit is one relaxed atomic load. With a pipeline, the emit path takes no lock and does not allocate in the steady state (`tests/alloc.rs`).
- Keep the resident memory at or below `RESIDENT_BUDGET_BYTES` (1.25 MiB). A full queue drops slabs and records a `GapNotice`. It never blocks the caller.
- `FrameProbe` makes the frame records of one window. A draw records the phase times and the change of the work totals. A present adds its time and emits the frame. A frame without a present stays in the ring for `drain_into`.
- An audit fact (`FactClass::Audit`) always has `Delivery::Durable`. It skips the ring and goes synchronously to the `DurableSink`.
- Collection keeps all data. Only the output stage (`ProcessorChain`: the Tier-A pruner, custom processors, and `LegalRedactSlot`) folds or changes data before a sink.
- Only add to the `ATEL` wire format: new frame kinds and new field tags. Never change the meaning of an existing one. Decoders skip unknown frame kinds and undeclared tags, and reject wire types `5` to `7`.
- Keep `rust-toolchain.toml` and `rustfmt.toml` byte-identical to `packages/frontend/`.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p telemetry
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p telemetry --all-targets -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p telemetry --target wasm32-unknown-unknown
./scripts/check-invariants.sh
```

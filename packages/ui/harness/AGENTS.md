# Working in `packages/ui/harness/` (for agents)

`packages/ui/harness/` (`ui-harness`) runs declarative screenshot scripts against one headless window, compares screenshots on the CPU, and profiles harness runs. Only `harness` builds of the app shells use it: `bs-harness`, `desktop-harness`, and `mobile-harness` add it through their `harness` feature.

## Rules

- `ui-harness` depends only on `ui` (with `harness`), `ui-tokens`, and `telemetry` among the workspace crates. `packages/frontend/scripts/check-invariants.sh` rejects other workspace dependencies, and rejects `ui` and `ui-kit` when they depend on `ui-harness`.
- Keep the crate domain-neutral. It knows no editor, document, workspace, or product term. An app shell gives it a window through `ShotHost` and reads its own settings from `ShotConfig::host`.
- The crate compiles to nothing on `wasm32-unknown-unknown`. Keep `#![forbid(unsafe_code)]`.
- Never call `Instant::now` or `SystemTime::now`. Steps move time only on the scheduler clock (`advance_ms`). Only `trace.rs` reads host time, through `ui::clock_now` and `ui::system_now`, and only while a trace session runs.

## Script steps

`script.rs` reads a `ShotBatch` (JSON: `config` and `steps`, each step tagged by `op`). The 13 steps are `wait_frames`, `advance_ms`, `dump_ids`, `click_id`, `click_xy`, `hover_id`, `hover_xy`, `drag`, `scroll`, `key`, `type_text`, `ime_preedit`, and `shot`. Steps send real platform input through the window. Before each step other than `wait_frames` and `advance_ms`, the runner draws the frame that earlier input made stale. `wait_frames` and `advance_ms` draw their own frames, so a `shot` right after them draws no extra frame. A missing element ID fails the step and lists the nearest IDs of the frame.

## Profiling

- `alloc.rs` counts the heap allocations of a thread. A harness binary expands `ui_harness::install_counting_allocator!()` once (the crate itself keeps `#![forbid(unsafe_code)]`). Counting runs only while a `CountingScope` is open; scopes nest. The hooks use `try_with`, so a free during thread teardown is not counted and never panics.
- `trace.rs` runs one `TraceSession` at a time. The three harness binaries start one from `AFFINE_TRACE=perfetto:<file>,parquet:<dir>,steps,alloc` (any combination). The session installs a telemetry pipeline with `PruneTier::TierC`. It records spans with monotonic time, thread CPU time (Linux), and allocations (`alloc`). With `steps`, each script step gets a span. It keeps the presented frames from the pipeline and the frames without a present that `run_steps` drains from the window. `finish` puts collection back on `NullSink`. Then it writes a Chrome trace event JSON file (`perfetto.rs`) and the `session_dim`, `ev`, `span`, `frame_sample`, and `fault` tables. Without a session, a span costs one relaxed atomic load.
- `parquet_v1.rs` writes flat Parquet files with no dependency. Each file has one row group, one uncompressed `PLAIN` page for each column, and a Thrift compact footer. Optional columns have bit-packed definition levels. Check a format change with a real reader (DuckDB or PyArrow).

## Comparison

`compare.rs` puts two PNG files side by side with labels, size notes, and an optional pixel difference panel (`--diff`), or stacks pairs from a JSON grid. It runs on the CPU only, so it has no GPU texture size limit.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p ui-harness --lib
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p ui-harness --target wasm32-unknown-unknown
```

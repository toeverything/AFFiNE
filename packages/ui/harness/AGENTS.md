# Working in `packages/ui/harness/` (for agents)

`packages/ui/harness/` (`ui-harness`) runs declarative screenshot scripts against one headless window and compares screenshots on the CPU. Only `harness` builds of the app shells use it: `bs-harness`, `desktop-harness`, and `mobile-harness` add it through their `harness` feature.

## Rules

- `ui-harness` depends only on `ui` (with `harness`), `ui-tokens`, and `telemetry` among the workspace crates. `packages/frontend/scripts/check-invariants.sh` rejects other workspace dependencies, and rejects `ui` and `ui-kit` when they depend on `ui-harness`.
- Keep the crate domain-neutral. It knows no editor, document, workspace, or product term. An app shell gives it a window through `ShotHost` and reads its own settings from `ShotConfig::host`.
- The crate compiles to nothing on `wasm32-unknown-unknown`. Keep `#![forbid(unsafe_code)]`.
- Never read a wall clock (`Instant::now`, `SystemTime::now`). Steps move time only on the scheduler clock (`advance_ms`).

## Script steps

`script.rs` reads a `ShotBatch` (JSON: `config` and `steps`, each step tagged by `op`). The 13 steps are `wait_frames`, `advance_ms`, `dump_ids`, `click_id`, `click_xy`, `hover_id`, `hover_xy`, `drag`, `scroll`, `key`, `type_text`, `ime_preedit`, and `shot`. Steps send real platform input through the window. Before each step other than `wait_frames` and `advance_ms`, the runner draws the frame that earlier input made stale. `wait_frames` and `advance_ms` draw their own frames, so a `shot` right after them draws no extra frame. A missing element ID fails the step and lists the nearest IDs of the frame.

## Comparison

`compare.rs` puts two PNG files side by side with labels, size notes, and an optional pixel difference panel (`--diff`), or stacks pairs from a JSON grid. It runs on the CPU only, so it has no GPU texture size limit.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p ui-harness --lib
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p ui-harness --target wasm32-unknown-unknown
```

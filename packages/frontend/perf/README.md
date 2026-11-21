# Native Playground CI Performance Guardrail

Zero-dependency `N-3` regression detector for `darksky/native-playground`.

## Metrics Schema (`schema.json`)

Every CI run emits `perf-metrics.json` containing:

- `schema_version`: integer `1`.
- `commit`: full 40-character lowercase Git SHA.
- `timestamp_utc`: ISO-8601 UTC timestamp.
- `ci_wall_ms`: shared-runner wall-clock durations (`lint_and_wasm`, `headless_linux`, `total_critical_path`).
- `artifacts_bytes`: deterministic build output sizes (`web_wasm_raw`, `web_wasm_gzip`, `headless_bin`).
- `benchmarks`: deterministic engine timings (`{ median, p95 }`, with `p95 >= median`) and work counters:
  - `doc_1k_edits_ms`
  - `room_sync_1k_ops_ms`
  - `layout_10k_blocks_cold_ms`
  - `layout_single_keystroke_ms`
  - `layout_single_keystroke_blocks_relayout`
  - `edgeless_1k_pan_zoom_frame_ms`
  - `headless_frame_render_ms`
  - `telemetry_emit_ns`: nanoseconds of one steady-state telemetry emit (`bs-harness bench`).
  - `telemetry_emit_allocs`: heap allocations of 10,000 steady-state telemetry emits.

Individual sub-keys inside `ci_wall_ms`, `artifacts_bytes`, and `benchmarks` are optional (or `null`) when a benchmark or artifact is not yet produced by CI. Never emit synthetic `0` placeholders for unmeasured metrics: omitted or `null` baseline keys transition cleanly through `BOOTSTRAP` when first introduced instead of triggering false `0 -> positive` (`+inf%`) regressions.

## Regression Gate vs Advisory Timings

Current commit metrics are compared against the completed push run from **3 distinct prior commits (`N-3`)** strictly older than the commit under test (`--current-created-at` or the commit's earliest push run on the branch).

- **Library / seeding mode (default)**: If `N-3` has no valid `perf-metrics.json` artifact, the comparator walks `N-3 -> N-2 -> N-1`; with 0 valid prior baselines (such as the initial seeding runs of a new integration branch like `darksky/np/nc` before 3 runs exist) it emits `baseline_depth: "bootstrap"`. `--require-baseline` requires at least `N-1` (`baseline !== null`).
- **Strict `N-3` CI mode (`--require-n3`)**: Used on established branches (`native-playground.yml`). Requires `baseline_depth === "N-3"`, a 40-char `baseline_commit`, zero unacknowledged `DROPPED` metrics (`baseline != null && current == null`), and zero unacknowledged `BOOTSTRAP` metrics (`baseline == null && current != null`). If all prior artifacts expire after retention, set `NP_ALLOW_PERF_BOOTSTRAP=1` for 3 seeding runs on the integration branch to re-establish `N-3`.

1. **Deterministic hard gate (`artifacts_bytes.*`, work counters under `benchmarks.*` (keys that end in neither `_ms` nor `_ns`), and unacknowledged `DROPPED` / `--require-n3` `BOOTSTRAP` metrics)**:
   - Flagged as `REGRESSED` (`DROPPED` when missing in `current`, `BOOTSTRAP` when missing in `N-3` under `--require-n3`; sets `has_hard_regression: true`) whenever `(current - baseline) / baseline * 100 > 10.0%` (strictly greater than `--threshold-pct`), or when `baseline === 0` and `current > 0`.
   - Absolute ceilings (`ABSOLUTE_CEILINGS`) on deterministic counters apply with and without a baseline, also to an acknowledged `bootstrap`: `benchmarks.telemetry_emit_allocs` above `0` is `REGRESSED`. Timings get no absolute ceiling.
   - `--fail-on-regression` exits `1` when `has_hard_regression` is `true`.
2. **Shared-runner wall-clock advisories (`benchmarks.*_ms`, `benchmarks.*_ns`, and `ci_wall_ms.*`)**:
   - `benchmarks.*_ms` and `benchmarks.*_ns` exceeding `> 10.0%`, and `ci_wall_ms.*` exceeding both `> 10.0%` and `> 15000` ms (`--ci-wall-min-delta-ms`), are reported as `ADVISORY_SLOWDOWN` (`advisory: true`, `regressed: false`, sets `has_advisory_slowdown: true`).
   - Advisory timings are surfaced in the Markdown summary and `advisory_metrics` in `perf-verdict.json` for investigation on pinned hardware without failing shared-runner CI.

## Same-job performance report

The report uses the existing `harness-linux-x64-bs` artifact from integration branch pushes. The artifact expires after three days. The workflow skips the upload when Changed Paths reports `desktop-host-only` or `desktop-leaf-only`.

If the direct parent has no usable `harness-linux-x64-bs` artifact, CI walks up to ten first-parent commits in `perf-parent-commits` to find the nearest ancestor that published one. The JSON sentinel block and step summary record `baseline_sha`, `baseline_distance` (`1` for the direct parent, `2+` for an ancestor), and `direct_parent_skip_reason`. Only when the full ancestor window has no usable artifact does it record `no_parent_binary`.

Each report uses one ABBA and one BAAB block. Each slot runs the same bench in a new process. When the stripped SHA-256 values match, both arms use the parent binary to measure noise.

Both arms use runtime inputs from the candidate checkout and the system Mesa drivers. The comparison varies the executable. The 150-second budget covers the parent artifact lookup, download, and eight benchmark slots.

If the job reaches 17 minutes, the script writes a skip reason to the summary and exits before it starts any subprocess. Each GitHub request has at most 20 seconds and each benchmark slot has at most 45 seconds, within the 150-second budget. Each Git call that checks the parent history has a 10-second limit.

The report flags a slowdown only when all four pairs are slower and the relative median exceeds 10%. Smaller slowdowns can pass this rule. With four pairs, the smallest two-sided sign-test p is 0.125. Use p values for analysis across runs.

The Headless job summary shows the report. The job log contains a `perf-paired.json` group with one compact JSON line. The JSON also records block statistics, candidate and parent image versions, and the CPU configuration. This report does not affect the rolling gate.

Use the Headless job ID to read the JSON line between the two markers.

```sh
gh run view --log --job "$JOB_ID" | awk '
  /PERF_PAIRED_JSON_BEGIN$/ { in_report = 1; next }
  /PERF_PAIRED_JSON_END$/ { in_report = 0; next }
  in_report { sub(/^[^{]*/, ""); print }
'
```

The head of `perf-paired.json` follows the `pairedReport` definition in `perf/schema.json`.

## Lifecycle & Regression Acknowledgements (`accepted.json`)

Intentional increases, newly introduced metrics, and retired metrics are recorded in `perf/accepted.json` (loaded by default, or via `--accepted <path>`):

```json
[
  {
    "metric": "artifacts_bytes.web_wasm_gzip",
    "accepted_value": 800000,
    "reason": "Bundled new rich-text feature"
  },
  {
    "metric": "artifacts_bytes.headless_bin",
    "action": "bootstrap",
    "reason": "Newly introduced metric rolling into N-3"
  },
  {
    "metric": "benchmarks.layout_single_keystroke_blocks_relayout",
    "action": "drop",
    "reason": "Retired obsolete counter"
  }
]
```

- **Value ceiling (`action: "ceiling"`, default)**: When a metric triggers against the rolling baseline and `current <= accepted_value`, the row is marked `ACCEPTED` (`regressed: false`). Once `baseline >= accepted_value`, it is reported in `stale_acceptances`.
- **Intentional new metric (`action: "bootstrap"`)**: Marks `baseline == null && current != null` as `ACCEPTED_BOOTSTRAP` (`regressed: false`) under `--require-n3` for the 3-commit rolling window; once `N-3` includes the metric, it is reported in `stale_acceptances` for pruning.
- **Intentional metric removal (`action: "drop"`)**: Marks `baseline != null && current == null` as `ACCEPTED_DROP` (`regressed: false`); once `N-3` no longer contains the metric, it is reported in `stale_acceptances` for pruning.

## Usage

```sh
node packages/frontend/perf/compare-n3.mjs \
  --fetch-github \
  --repo toeverything/AFFiNE \
  --branch darksky/native-playground \
  --workflow native-playground.yml \
  --run-id "$GITHUB_RUN_ID" \
  --current artifacts/perf-metrics.json \
  --json-out artifacts/perf-verdict.json \
  --fail-on-regression
```

## Self-Tests

```sh
node --test packages/frontend/perf/*.test.mjs
```

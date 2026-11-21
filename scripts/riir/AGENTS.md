# Working in `scripts/riir/` (for agents)

`scripts/riir/` runs coordinate-free parity checks between AFFiNE `0.27.5` (JS) and the native Rust harnesses (`desktop-harness`, `bs-harness`, and `mobile-harness`). All JavaScript modules here use Node built-ins only when `--js-url` is not passed.

## Files

- `fetch-harness.sh`: downloads a cached Linux harness binary or builds one from the checkout.
- `parity-schema.mjs`: validates and normalizes coordinate-free scenario JSON files, computes canonical scenario hashes, and translates scenarios into `ui-harness` `ShotBatch` files.
- `compare-parity.mjs`: compares JS and Native snapshots under the three-tier contract and checks `intentional-deviations.json` on both sides.
- `js-driver.mjs`: drives the JS `0.27.5` browser target with a frozen virtual clock and caches oracle snapshots by `(v0275_sha, scenario_hash, env_hash)`.
- `run-parity.mjs`: runs one scenario end to end, writes the parity report, and calls `compare --diff` when a check fails and both PNGs exist.
- `intentional-deviations.json`: lists approved differences by `(scenario_scope, selector, field, js_expected, native_expected, decision_ref)`. Wildcards are forbidden.
- `scenarios/`: coordinate-free scenario JSON files and their frozen oracle fixtures.

## Recording a real JS 0.27.5 oracle

Record a real `js-0.27.5` oracle from a running `0.27.5` page with:

```sh
node scripts/riir/run-parity.mjs \
  --scenario scripts/riir/scenarios/db-481-multiselect.json \
  --js-url http://127.0.0.1:8080/ \
  --record-oracle scripts/riir/scenarios/db-481-multiselect.oracle.json \
  --gate --report-all
```

## Rules

- Keep every scenario coordinate-free. Never use pixel coordinates (`x`, `y`, `xy`, `offset`) or wall-clock sleeps. Advance time only with explicit `advance_ms` steps.
- Never replace a missing field with `0`. Any missing value is `UNMEASURED` and fails `--gate`.
- Every oracle file must declare `oracle_kind` (`"js-0.27.5"` or `"native-fixture"`), `scenario_hash`, and `env_hash`. `--gate` rejects `"native-fixture"` unless `--allow-native-fixture` is set for regression smoke tests.
- Fail `--gate` on any `DuplicateSnapshotId`, `AmbiguousTarget`, `NonJsOracle`, `UNMEASURED` field, or deviation drift on either side.
- Use `--report-all` to collect every mismatch in one pass without early exit.
- Keep `node --test scripts/riir/*.test.mjs` and `node scripts/ci/check-l0-tier-a.mjs` green after every edit.

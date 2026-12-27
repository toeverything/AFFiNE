# Working in `scripts/riir/` (for agents)

`scripts/riir/` runs coordinate-free parity checks between AFFiNE `0.27.5` (JS) and the native Rust harnesses (`desktop-harness`, `bs-harness`, and `mobile-harness`). All JavaScript modules here use Node built-ins only, including live `--js-url` runs via the native Chromium CDP driver.

## Files

- `fetch-harness.sh`: downloads a cached Linux harness binary or builds one from the checkout.
- `parity-schema.mjs`: validates and normalizes coordinate-free scenario JSON files, computes canonical scenario hashes, and translates scenarios into `ui-harness` `ShotBatch` files.
- `compare-parity.mjs`: compares JS and Native snapshots under the three-tier contract, checks `intentional-deviations.json` on both sides, and reports each Native label that `text_metrics.overflowed` marks as cut off without an intended ellipsis (`TEXT_OVERFLOW`, fails `--gate`, whatever the JS side shows). A target whose JS selector could not be filled (`unresolved_targets`) is `UNMEASURED` for every metric.
- `compare-menu.mjs`: menu and popover subtree metrics (`menu.items`, `menu.text`, `menu.selected`, `menu.disabled`, `menu.submenu`). A check names the subtree by `prefix` (with `direct: true` for its direct items only, and `exclude` for suffixes to skip). Its items are the elements in it, except the cards and inputs that report `state.menu_item: false`. An item without `state.disabled` stays in `menu.items` and `menu.text`, and `menu.disabled` is `UNMEASURED`. Items pair by their text, because each side keys them in its own way: semantic Native IDs, `<prefix><index>` for a JS `js_item_selector`.
- `snapshot-elements.mjs`: snapshot normalization, target and prefix resolution, and visual order.
- `deviations.mjs`: validates and loads `intentional-deviations.json`.
- `cdp-driver.mjs`: zero-dependency Chromium CDP driver (Node 22+ built-in `WebSocket`, `fetch`, and `child_process`). Spawns a local system Chromium (`--chromium` / `RIIR_CHROMIUM_EXECUTABLE` / `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH` / system paths) or attaches to an existing endpoint (`--cdp-url` / `RIIR_CDP_URL`), installs the virtual clock via `Page.addScriptToEvaluateOnNewDocument`, and terminates any spawned process on exit.
- `js-driver.mjs`: drives the JS `0.27.5` browser target with a frozen virtual clock and caches oracle snapshots by `(v0275_sha, scenario_hash, env_hash)`. Each element also carries `state` from `aria-checked`, `aria-selected`, `aria-expanded`, `aria-disabled`, and `aria-haspopup` (not `"false"`), from the Lit `affine-menu-button` / `affine-menu-sub-menu` rows (`selected` from `.selected-item`), and from the React `menuitem`, `menuitemcheckbox`, and `menuitemradio` rows (`.disabled`, `[data-disabled]`, `.selected`, `.checked`). An `input` or `textarea` gives its value as its text, also when it is empty. A list item keeps its `data-parity-id` or `data-testid` only when it starts with the prefix of the check, else it is `<prefix><index>` with the ID in `source_id`. `text_metrics.overflowed` reads only elements that clip text of their own (`overflow-x: hidden` or `clip`), never scroll containers.
- `js-bindings.mjs`: fills the `{{name}}` placeholders of JS selectors from the live page (`js_bindings`).
- `run-parity.mjs`: runs one scenario end to end, writes the parity report, and calls `compare --diff` when a check fails and both PNGs exist.
- `intentional-deviations.json`: lists approved differences by `(scenario_scope, selector, field, js_expected, native_expected, decision_ref)`. Wildcards are forbidden.
- `scenarios/`: coordinate-free scenario JSON files and their frozen oracle fixtures. `scenarios/fixtures/db-column-menu.*.native.json` are real `bs-harness` frames of the showcase column menu (closed, `Number Format` open, `Type` open) from `db-column-menu.batch.json`, kept to the elements under `overlay.database_popover.column_menu` without their callsites and paint, for the menu metric tests.

## Recording a real JS 0.27.5 oracle

Record a real `js-0.27.5` oracle from a running `0.27.5` page with zero npm dependencies:

```sh
node scripts/riir/run-parity.mjs --scenario scripts/riir/scenarios/db-481-multiselect.json --js-url http://127.0.0.1:8080/ --record-oracle scripts/riir/scenarios/db-481-multiselect.oracle.json --gate --report-all
```

Driver options:

- Default (`--driver auto`): uses the native CDP driver with system Chromium (`/usr/bin/chromium`, `/usr/bin/chromium-browser`, `/usr/bin/google-chrome`, or macOS Chrome) or `--cdp-url` / `RIIR_CDP_URL`.
- `--chromium <path>` (or `RIIR_CHROMIUM_EXECUTABLE` / `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`): select a specific Chromium binary.
- `--cdp-url <ws://...|http://...>` (or `RIIR_CDP_URL`): attach to an already-running Chromium DevTools endpoint.
- `--driver playwright`: force `playwright` / `playwright-core` (passing `executablePath` when a system binary is resolved).
- `--wait-ready <css-selector|none>`: install the virtual clock before navigation, pump virtual time until the selector mounts with a non-zero box and page-level `row_title`/`column_name` bindings resolve, then reset `Date` to the target epoch via `setSystemTime`. Defaults to the first DOM step's static `js_selector` (no `{{...}}` placeholder) for `--js-url` runs. Pass `none` to skip hydration pumping.
- `--wait-ready-timeout <ms>`: positive integer timeout for `--wait-ready` (default `30000`).

## JS selectors and `js_bindings`

JS selectors follow the `0.27.5` DOM, never the Native IDs: a table cell is `dv-table-view-cell-container[data-row-id][data-column-id]`, and the tag picker is `affine-multi-tag-select` with `[data-testid='tag-option-list']` rows that carry `data-wc-dnd-draggable-id`. The JS page has model IDs of its own, so a selector names them as `{{name}}` placeholders, and the scenario declares each one in `js_bindings` by a text that both sides show:

- `{ "row_title": "<text>" }`: the `data-row-id` of the one table cell with this text.
- `{ "column_name": "<text>" }`: the `data-column-id` of the one column header with this text.
- `{ "tag_option": "<text>" }`: the `data-wc-dnd-draggable-id` of the one open tag option with this name.
- `{ "value": "<text>" }`: the text as given.

A binding resolves when a step or the final snapshot first uses it. A step stops when a binding matches no element or more than one. A check target whose binding does not resolve goes into `unresolved_targets` of the snapshot with the reason, and its checks are `UNMEASURED`, also with `expect_absent` or `expect_empty`. Any other driver error stops the run. `run-parity.mjs --js-bind <name>=<value>` sets a binding directly.

To record the `db-481-multiselect` oracle, open a `0.27.5` page whose database has a row titled `Native Database Views` and a `Tags` multi-select column with the options `Mobile`, `Core`, and `UI` (the showcase database), then run the command above with its URL.

## Semantic states and text metrics

`state.<name>` metrics (`state.checked`, `state.selected`, `state.expanded`, `state.disabled`, `state.select_mode`, `state.submenu`, `state.day`) compare the `state` map of each side exactly. `text_metrics.overflowed` compares whether a label is cut off. The Native hosts fill both from `ui_kit::snapshot_meta` markers. See `packages/ui/harness/AGENTS.md`.

## Rules

- Keep every scenario coordinate-free. Never use pixel coordinates (`x`, `y`, `xy`, `offset`) or wall-clock sleeps. Advance time only with explicit `advance_ms` steps.
- Never replace a missing field with `0`. Any missing value is `UNMEASURED` and fails `--gate`.
- Every oracle file must declare `oracle_kind` (`"js-0.27.5"` or `"native-fixture"`), `scenario_hash`, and `env_hash`. `--gate` rejects `"native-fixture"` unless `--allow-native-fixture` is set for regression smoke tests.
- Fail `--gate` on any `DuplicateSnapshotId`, `AmbiguousTarget`, `NonJsOracle`, `UNMEASURED` field, `TEXT_OVERFLOW`, or deviation drift on either side.
- Use `--report-all` to collect every mismatch in one pass without early exit.
- Keep `node --test scripts/riir/*.test.mjs` and `node scripts/ci/check-l0-tier-a.mjs` green after every edit.

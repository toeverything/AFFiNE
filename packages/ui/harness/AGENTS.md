# Working in `packages/ui/harness/` (for agents)

`packages/ui/harness/` (`ui-harness`) runs declarative screenshot scripts against one headless window, compares screenshots on the CPU, and profiles harness runs. Only `harness` builds of the app shells use it: `bs-harness`, `desktop-harness`, and `mobile-harness` add it through their `harness` feature.

## Rules

- `ui-harness` depends only on `ui` (with `harness`), `ui-tokens`, and `telemetry` among the workspace crates. `packages/frontend/scripts/check-invariants.sh` rejects other workspace dependencies, and rejects `ui` and `ui-kit` when they depend on `ui-harness`.
- Keep the crate domain-neutral. It knows no editor, document, workspace, or product term. An app shell gives it a window through `ShotHost` and reads its own settings from `ShotConfig::host`.
- The crate compiles to nothing on `wasm32-unknown-unknown`. Keep `#![forbid(unsafe_code)]`.
- Never call `Instant::now` or `SystemTime::now`. Steps move time only on the scheduler clock (`advance_ms`). Only `trace.rs` reads host time, through `ui::clock_now` and `ui::system_now`, and only while a trace session runs.

## Script steps

`script.rs` runs a JSON `ShotBatch` with `config` and `steps`. Each step has an `op` tag. See `src/script_steps.rs` for the full list of steps and fields. Steps send platform input through the window. The runner refreshes a stale frame before sending input or reading the screen. The clock and frame steps draw their own frames.

An element ID is a frame key: `<surface>/.../<local_id>` inside snapshot surfaces (panes, a peek, overlays), or the local ID alone outside them. A step can also give a local ID without its surfaces when exactly one element in the frame has it. These failures stop the step:

- `TargetNotFound`: no element has the ID. The error lists the nearest keys.
- `AmbiguousTarget`: the local ID is in more than one surface. The error lists every full key.
- `DuplicateSnapshotId`: the frame recorded a key more than once. Any step that reads the frame fails, and the error lists each repeated key.

### Drag and capture frames

Use `drag` for a complete drag with no intermediate captures. It resolves both endpoints before it presses the button. Use these steps to capture a drag while the pointer is down.

1. Use `pointer_down` with either `id` or `xy`. The button defaults to `left`. Optional `modifiers` apply to every pointer event until release.
2. Use `pointer_move` with either `id` or `xy`. The pointer moves in equal steps from its current position. Set `steps` to a positive integer. The default is one.
3. Use `pointer_up` to release at the current position.

An `id` targets the center of an element in the current frame. An `xy` is a pair of logical pixel coordinates. Each move requests a frame. The separate pointer steps can refresh a stale frame between inputs, including after the press. Use `wait_frames` for more frames or `advance_ms` to move the scheduler clock during a hold. Use `shot` to capture the held state. Finish each hold before the next press, click, hover, or `drag`, and before the script ends.

Optional `frames_dir` on `pointer_move` saves one full-window PNG per movement step before release. Relative directories resolve against the same base as `shot`. Each move starts at `0001.png`. The script can use each frame directory once, even through different paths to the same directory. The runner checks every frame directory before sending input. It then removes existing PNG files with four-digit names such as `0001.png`.

```json
{
  "steps": [
    {"op": "pointer_down", "xy": [80, 140]},
    {"op": "pointer_move", "xy": [180, 240], "steps": 5, "frames_dir": "drag"},
    {"op": "advance_ms", "ms": 300},
    {"op": "shot", "out": "held.png"},
    {"op": "pointer_up"}
  ]
}
```

### Read a frame with `dump_ids`

`{"op":"dump_ids","prefix":"page.block.","out":"blocks.json"}` writes a JSON array
in ID order. Omit `out` to write to stdout. Each row starts with `id`, `bounds`,
`text`, `role`, `interactive`, and `focused`. Bounds use logical window pixels.
The optional `prefix` matches the start of the full key or of the local ID.

The BlockSuite hosts append these fields when the corresponding element is in the frame.

- A `page.block.<id>` row carries the full JS `flavour` and a short `type`,
  for example `paragraph:h2`, `list:todo`,
  `code:rust`, or `database:kanban`. The first part is the JS flavour without
  `affine:`. Subtypes use the original model value. To-do rows carry `checked`,
  code rows carry `language`, and database rows carry the active `view`.
- Rich-text blocks carry `marks`, an array of JS delta runs in model order,
  each with `insert` and optional `attributes`. Embeds keep the original
  value. Attribute keys such as `bold`, `italic`, `underline`, `strike`,
  `code`, `link`, and `reference` appear in alphabetical order.
  `type` and `marks` read the shared document, while the existing `text`
  field can show uncommitted IME composition.
- `edgeless.viewport` carries `tool`, `viewport_center` as world `[x,y]`, and
  `zoom` as a multiplier. For example, `1.25` is 125%.
  The link and mind map menus use the JS `default` tool.

A script with `dump_ids` also registers the visible database regions. IDs are
descendants of `page.block.<id>`.

- `views`, `views.tab.<view-id>`, `views.more`, and `views.add` identify the
  view bar and its controls. `toolbar.filter`, `toolbar.sort`, `toolbar.search`,
  and `toolbar.view_settings` identify the tools when they are available. The dump includes a tool
  only while it is visible, for example when the pointer hovers over the database on desktop.
- A Table view uses `header.<column-id>`, `cell.<row-id>.<column-id>`, and
  `new_record`. Empty visible cells carry empty text. A grouped cell adds
  `.group.<group-key>` so repeated records have distinct IDs.
- A Kanban view uses `kanban.group.<group-key>` and
  `kanban.group.<group-key>.card.<row-id>`. A multi-select card has an ID in
  each group where it appears. A shown lane add button ends in `.new_record`.
- A Calendar view uses `calendar.day.<YYYY-MM-DD>` and
  `calendar.day.<YYYY-MM-DD>.event.<row-id>`. For a multi-day event the date
  is the start of the drawn segment. Phone agenda cards use
  `calendar.agenda.<YYYY-MM-DD>.event.<row-id>`. A shown add button ends in
  `.new_record`. Hover overlays may use their own IDs, such as
  `overlay.calendar_day_new_row` and `overlay.kanban_lane_footer_add`.

View, row, and column suffixes use model IDs and keep their identity through
filtering, sorting, and scrolling. The export escapes `%` as `%25` and `.` as
`%2E` inside these suffixes and the group keys. The dump contains only the
regions visible in the current frame. The dump adds model fields to existing
block roots whose visible region intersects their editor viewport. Page
registers a root when the entire block fits vertically in the viewport.
A clipped database can still have visible child regions. A row inside a
snapshot surface also carries `surface`, and a row inside an overlay carries
`owner`.

Expect new rows when filtering by `page.block.`. To count blocks, select rows
with `flavour`. The host runs `with_database_snapshots` around window setup
and replay so the first layout has the needed geometry. Reusing an open window
requires rebuilding the layout and its cached block bodies. Programmatic
`run_steps` has no host and emits the base fields.

### Desktop document row controls

Use `prefix: desktop.list.doc.` to list document rows. Use `prefix: desktop.explorer.`
to find their hover controls.

Hover `desktop.list.doc.<doc-id>` to show the controls. The favorite button uses
`desktop.explorer.favorite.<doc-id>`. The More button uses `desktop.explorer.doc_menu.<doc-id>`.

After the menu opens, click a menu item by its `desktop.explorer.menu.<action>` ID,
such as `desktop.explorer.menu.favorite`.

## Profiling

- `alloc.rs` counts the heap allocations of a thread. A harness binary expands `ui_harness::install_counting_allocator!()` once (the crate itself keeps `#![forbid(unsafe_code)]`). Counting runs only while a `CountingScope` is open; scopes nest. The hooks use `try_with`, so a free during thread teardown is not counted and never panics.
- `trace.rs` runs one `TraceSession` at a time. The three harness binaries start one from `AFFINE_TRACE=perfetto:<file>,parquet:<dir>,steps,alloc` (any combination). The session installs a telemetry pipeline with `PruneTier::TierC`. It records spans with monotonic time, thread CPU time (Linux), and allocations (`alloc`). With `steps`, each script step gets a span. It keeps the presented frames from the pipeline and the frames without a present that `run_steps` drains from the window. `finish` puts collection back on `NullSink`. Then it writes a Chrome trace event JSON file (`perfetto.rs`) and the `session_dim`, `ev`, `span`, `frame_sample`, and `fault` tables. Without a session, a span costs one relaxed atomic load.
- `parquet_v1.rs` writes flat Parquet files with no dependency. Each file has one row group, one uncompressed `PLAIN` page for each column, and a Thrift compact footer. Optional columns have bit-packed definition levels. Check a format change with a real reader (DuckDB or PyArrow).

## Comparison

`compare.rs` puts two PNG files side by side with labels and an optional pixel difference panel (`--diff`), or stacks pairs from a JSON grid. It copies the images unscaled. Two images of different sizes are an error, so a size regression cannot hide behind a scale. Only `--keep-2x` shows images of different sizes side by side, and `--diff` always needs two images of one size. It runs on the CPU only, so it has no GPU texture size limit.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p ui-harness --lib
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p ui-harness --target wasm32-unknown-unknown
```

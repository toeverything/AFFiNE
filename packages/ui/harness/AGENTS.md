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

### Text metrics and semantic states

`ShotHost::annotate_snapshot` adds evidence that the renderer does not record to each frame that `dump_ids` and `shot` read. The three app hosts call `ui_kit::apply_snapshot_meta`.

A view adds `ui_kit::snapshot_meta(&owner, || meta)` as a child of an element in the same snapshot surfaces as `owner`. The child is a zero-size marker with the local ID `meta~<owner local ID>`, and `apply_snapshot_meta` moves its evidence to the owner with the same surfaces, then removes every marker. So equal local IDs in two panes keep their own values, a frame that draws no marker has none, and a second call changes nothing. A marker whose owner is not in the frame changes nothing, and the values stay unmeasured.

- `SnapshotMeta::fit` gives a one-line label `text_metrics`: the label box centered in its control, `line_count` 1, and `overflowed` when the label shaped in full is wider than the control leaves it. `ellipsis_allowed` marks an intended ellipsis. The `text-truncation` audit rule and `scripts/riir` (`TEXT_OVERFLOW`) report a label that is cut off without one. The text buttons of `chrome.edgeless_element_toolbar` give their fit in their own font.
- `SnapshotMeta::states` gives `state`, a map of semantic states: `checked`, `selected`, `expanded`, `disabled`, `select_mode`, `menu_item` (flags), and `submenu` and `day` (texts, or `false` for a control that opens no submenu). A state that a view does not give is absent, never `false`.

`frame-audit` changes only the evidence of an element (`FrameElements::evidence_mut`), never its key, surfaces, or box.

### Read a frame with `dump_ids`

`{"op":"dump_ids","prefix":"page.block.","out":"blocks.json"}` writes a JSON array
in ID order. Omit `out` to write to stdout. Each row starts with `id`, `bounds`,
`text`, `role`, `interactive`, and `focused`, and adds `text_metrics` and `state`
when the element has them. Bounds use logical window pixels.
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
  `toolbar.view_settings`, and `toolbar.new_record` identify the tools when they are available.
  The dump includes a tool only while it is visible, for example when the pointer hovers over
  the database on desktop.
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

The controls show on every row, as in `0.27.5`. The favorite button uses
`desktop.explorer.favorite.<doc-id>`. The More button uses `desktop.explorer.doc_menu.<doc-id>`.
Writable list rows show `desktop.explorer.drag_handle.<doc-id>` in the left gutter on hover outside select mode.

After the menu opens, click a menu item by its `desktop.explorer.menu.<action>` ID,
such as `desktop.explorer.menu.favorite`.

A group header of a grouped list (`desktop.explorer.group_header.<key>`) has the state
`expanded`. Its `Select all` button (`desktop.explorer.group_select.<key>`) has `expanded`,
`select_mode` (the list selects documents), and `checked` (every document of the group is
selected). The header carries both state markers. The label and glyph have their own snapshots
for hover opacity.

### Database popovers

Each database popover that draws its rows as paint primitives has the node
`overlay.database_popover.<scope>` and one node for each control,
`overlay.database_popover.<scope>.<item>`, with the text that it paints inside the control.
The scopes are `column_menu`, `row_menu`, `view_menu`, `lane_menu`, `calc_menu`, `database_menu`,
`date_picker`, `more_views`, `add_group`, and the toolbar panels `filter`, `sort`,
`group_by`, `properties`, `view_settings`, `new_view`, `new_property`, `calendar_start`, and
`calendar_end`. `<item>` names the action, for example `sort.rule.0.order`,
`sort.column.<column-id>`, or `row_menu.delete`, and a field is `<scope>.input`. A repeated
item adds `_<n>` from 2, so it stays at the same level. An open submenu has its card
(`column_menu.type_menu`, `column_menu.number_format_menu`, `row_menu.move_to_menu`,
`calc_menu.count_menu`, `calc_menu.percent_menu`, `calc_menu.more_menu`, `sort.add_sort_menu`,
`sort.rule_<n>_column_menu`, or `sort.rule_<n>_order_menu`) and its rows under it, such as
`column_menu.number_format_menu.percent`. Each control has the states `disabled` (`false`) and
`submenu`: the ID of the submenu that it opens, open or not, else `false`. A submenu trigger also
has `expanded`, and a control that shows a value (a view, a layout, a column type, a number format,
the group-by column, a calculation, a calendar date column, a sort column or direction) has
`selected`. The cards, the inputs, and the close, back, and remove buttons have the state
`menu_item` (`false`), so menu checks skip them; they have no `disabled` or `submenu` state.
The tag picker keeps its own
`overlay.database_popover.select` IDs.

The calendar empty month hint is `calendar.empty_hint` (with `.new_record` and `.dismiss`),
and the hover `+ New row` of a day, `overlay.calendar_day_new_row`, has the state `day`
(`YYYY-MM-DD`).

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

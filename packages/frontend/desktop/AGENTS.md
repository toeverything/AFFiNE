# Working in `packages/frontend/desktop/` (for agents)

`packages/frontend/desktop/` (`affine-desktop`) is the L4 pure-Rust Web Desktop and Electron desktop application shell inside the client workspace rooted at `packages/frontend/Cargo.toml`.

## Scope and architecture

- `affine-desktop` owns the multi-pane `Workbench`, collapsible and resizable `AppSidebar` (workspace switcher, Quick Search, New Page/Edgeless, All Docs, Favorites, Journals, Folders/Collections/Tags tree, Trash, and Settings), multi-tab Split View with per-pane `Entity<playground::PlaygroundView>` synchronized incrementally via Yjs V1 state-vector diffs (`encode_diff_v1`) through `DesktopDocStore` and per-pane `NavHistory`, `Cmd/Ctrl+K` `QuickSearch`, centered `PeekView`, physically isolated `ComposerDraftStore` with SHA-256 content-addressed attachments and one-way idempotent importers, `wasm32` Web Desktop mount entry (`wasm_desktop_main`), and the `desktop-harness` offscreen verification CLI.
- Native read-only `.affine` / `<spaceId>.db` inspection opens via `SqliteDocStorage::open_read_only` (`sqlite_loader.rs`) with lazy per-document hydration and zero CRDT writeback. The read worker reuses one read-only connection of the current backing and reopens it when the backing changes, the file is replaced, or the last backing handle is dropped. It holds no read transaction between requests.
- Interactive mutations operate on in-memory `DesktopDocStore` sessions until the host binds a `WorkspaceSession` to the active workspace: the native host with its SQLite store and transport (`DesktopShellView::connect_workspace`), Web Desktop with its IndexedDB store (`DesktopShellView::bind_local_workspaces`, `workbench/local_workspace/`). From then on that `WorkspaceSession` is the single writer of the workspace (`doc_store/writer.rs`): shell commands (create, journal, rename, favorite, trash, restore, delete, folder placement) write to it first and the store projects the result. Editor and store document edits join one ordered queue, and every session write merges that queue first.
- Favorites live in the `userdata$<uid>$favorite` table (`doc_store/favorites.rs`), one row per document, folder, collection, or tag, ordered by fractional `index`. The Favorites section expands its folders, collections, and tags apart from the other sections, and a drag between its top-level rows changes only the favorite order. A workspace without the table reads the table of the `0.27.5` `__local__` user, else the documents that `db$docProperties` flags with `favorite: true`; the first favorite write copies them into the table.
- `doc_store/views.rs` builds the document lists, sidebar counts, folder tree, and Quick Search index once per metadata revision. Custom property filters also key the views on the revisions of the property tables. A table change that no store command made also builds the views again. The sidebar tree flattens into rows by expansion state and mounts only the rows that `ui_kit::VirtualList` places in the viewport and overscan.

Web Desktop (`wasm_desktop_main`) opens each showcase workspace from the documents that `hosts/web/desktop/start.js` reads from its nbstore IndexedDB store `local:workspace:<workspaceId>` (the workspace root, the `db$*` tables, the settings and favorite `userdata$*` tables, and one document per page), or seeds a workspace that the store does not hold. Each workspace has a session of its own, and the shell binds the session of the active workspace as its writer. Every 250 ms on the UI scheduler clock, and at once when the active workspace, its document list, or the open document changes, the shell writes the session updates and deletions of every workspace to the store and the route to the `?workspace=&doc=` query. An explicit `mode=page` or `mode=edgeless` sets the initial view mode for that document and stays in the URL until the route changes. `flush_web_desktop` writes them at once; the page calls it when it is hidden or unloaded. The shell also writes the app tabs of the active workspace (route, view mode, pin state, and split views of each tab) to the store with `LocalDocStore::set_tabs`, and Web Desktop keeps them in `localStorage`. At startup, before the first write, each workspace opens the tabs that the store kept for it, and then the route and the split view of the URL open in the active workspace. Without IndexedDB, or when the stored documents do not decode, the showcase runs in memory only.

The workbench drives the connected session every second on the UI scheduler clock. SQLite runs on the host runtime. When the workbench switches workspaces or disconnects, it commits the bound session to its original SQLite store before it stops the timer.

## Cloud accounts

The desktop shell starts in a local workspace. The composition root attaches a `DesktopCloud` with semantic session, catalog, probe, and vault ports. It supplies the account-scoped workspace session and the same editor queue that it drains for sync. Every 250 ms on the UI scheduler clock (`start_web_cloud_clock`) the shell ticks the host replicas (`DesktopCloudHost::tick_web_workspace`), takes their account errors, and projects the bound replica into the workbench, on Web Desktop and on the native host. The shell runs account operations with the UI executor and reads sync status from the bound session. A revoked workspace leaves the workbench before the shell waits for host I/O.

The host stores the workspace move snapshot before the create request. It applies a durable, idempotent workspace registry switch before the shell releases the source write fence. It stores a local copy before completing a sign-out that keeps unsynced changes.

On native desktop the file vault serializes generation checks with one file lock. The host supplies the cipher of each record. The vault keeps retired epochs apart from active ciphertext. The OAuth receiver accepts one loopback callback with the expected path, host and state.

## Collaboration surfaces

The composition root attaches optional collaboration ports (`DesktopCollabPorts`) for `WorkspaceMembersPort`, `DocPublicationPort`, `DocHistoryPort`, `DesktopLocalCopyHost`, and `PublicDocReader`.

- `settings_modal/members.rs` and `cloud/{members_ops.rs,leave_ops.rs}` manage paginated workspace members, email invitations, TTL invite links, role updates, ownership transfer, member removal, and leave-workspace unsynced-edit guards scoped strictly by `(AccountScope, workspace_id)` with globally unique local copy IDs.
- `views_extra/invite_modal.rs` and `cloud/invite_ops.rs` handle signed-out invite prompts (`A workspace on <host>`), automatic preview resumption after sign-in, and all invite acceptance outcomes.
- `workbench/topbar/menu/share_publish.rs` and `cloud/share_ops.rs` gate cloud publication toggles and view-mode changes on `can_publish`/`can_unpublish` across view, action, and keyboard paths.
- `cloud/public_reader.rs` isolates anonymous `PublicDocReader` state and memory-only snapshots/blobs from `AccountScope`, `CredentialVault`, `WorkspaceSession`, and disk persistence, fails closed on corrupt snapshots, queues rapid link switches, and paginates long documents in `O(200)` sections.
- `views_extra/history_modal.rs` and `cloud/history_ops.rs` drive cursor-paginated version timelines (`before: Option<&str>`), memory-only `HistoryPreviewSession` preview and structured `HistoryDiff`, and fail-closed pre-restore guards (`!has_pending_push`, not write-fenced, matching `space_id`) before `prepare_revert`, `archive_before_recover`, and `ArchivedHistoryRevert::apply_and_commit`.

## Domain boundaries and invariants

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Depend only on workspace crates allowed by `packages/frontend/scripts/check-invariants.sh` (`ui-tokens`, `ui`, `ui-kit`, `blocksuite-playground-doc`, `blocksuite-preview`, `blocksuite-editor`, `playground`, `affine-store`, `affine-client`, `affine-legacy-import`). Never depend on `packages/frontend/mobile` or `packages/frontend/hosts/*`.
- Keep `ComposerDraftStore` physically isolated from collaborative `<spaceId>.db` workspace databases. Never store unpublished drafts inside `<spaceId>.db`.
- Drive all time-based logic from explicit timestamps or the scheduler clock. Never call system wall clocks (`Instant::now`, `SystemTime::now`, `Zoned::now`, `Timestamp::now`).
- Keep zero `is_headless` branches and zero inline `#[cfg(any(test, feature = "harness"))]` branches in shipping view modules.
- Keep every `.rs` file at or below 800 non-test lines, zero `super::super::`, and `wasm32-unknown-unknown` builds warning-free.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-desktop --target wasm32-unknown-unknown
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-desktop
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-desktop --features harness --bin desktop-harness -- audit
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-desktop --features harness --bin desktop-harness -- gallery --out evidence/desktop
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-desktop --features harness --bin desktop-harness -- scale
./scripts/check-invariants.sh
```

# Working in `packages/frontend/mobile/` (for agents)

`packages/frontend/mobile/` (`affine-mobile`) is the L4 pure-Rust mobile product shell inside the client workspace rooted at `packages/frontend/Cargo.toml`.

## Scope and integration boundary

- `affine-mobile` owns the interactive 4-TabBar product shell (`Home`, `Explorer`, `Journals`, `Search`), 10-group `Settings` (including `Settings -> Account`), `WorkspaceDrawer` and multi-server `WorkspaceSelector` (`ServerRegistry`, grouped accounts, native-only `AddServerSheet`), `SignInSheet` (four entry points via `SignInFlow`), `ConfirmSignOut` two-phase `SavingLocalCopy` sign-out, resumable `EnableCloud` migration sheet (`CloudCopySource`, `prepare_create` -> `create_remote`, `RootCheck`), `AccountAccess::{Active, VaultLocked, ReauthRequired, Sealed}` guards with non-blocking reauth banner and sealed workspace evacuation, `Page` header (`Breadcrumb`, collaborator badge pill driven by `AwarenessBridge`, `Read-only` / `Editing` toggle, the journal week strip of a journal, `DocActions` sheet with the `Page | Edgeless` view switch and `Default to Edgeless mode`, `View Info`, `Location & Trail`, `Table of contents`, and same-day journal conflict sheets, independent `Backlinks` pill/sheet), embedded live `Entity<playground::PlaygroundView>` (`hide_chrome = true`, `WorkspaceDocDirectory` injection, the document's primary mode or the session's view mode, Page and Database edits gated by `page_readonly` for trashed docs and the `Read-only` toggle, Edgeless edits gated also by `enable_mobile_edgeless_editing`), `MobileBackCoordinator`, and frame-1 `AccessibilityTree` publication.
- Live `affine-store` / `affine-client` SQLite WAL persistence and `SpaceSync` bridge attach via `workspace_bridge/` (for Rust workspace sessions; native iOS and Android thin hosts currently mount `playground::PlaygroundView` + `SqliteWorkspaceStore` bridges directly); `showcase::seed_showcase_state` supplies deterministic in-memory workspaces for offline harness verification and preview galleries.

## Domain boundaries and invariants

- Keep `#![forbid(unsafe_code)]` at the crate root.
- Depend only on workspace crates allowed by `packages/frontend/scripts/check-invariants.sh` (`ui-tokens`, `ui`, `ui-kit`, `affine-store`, `affine-legacy-import`, `affine-client`, and `blocksuite/crates/*`). Never depend on `packages/frontend/hosts/*` or `packages/frontend/desktop`.
- Use logical inline geometry (`ui_kit::LogicalEdges`, `ui_kit::LogicalStyled`, `ui_kit::SafeArea`, `inline_start`, `inline_end`) instead of physical left/right layout helpers so `ar`/`fa`/`ur` locales mirror cleanly.
- Drive all transitions from closed-form scheduler time (`ui::Motion`, `ui_kit::Sheet`, `ui_kit::evaluate_micro_icon`). Never call system wall clocks (`Instant::now`, `SystemTime::now`, `Zoned::now`, `Timestamp::now`).
- Keep `Settings` aligned with the 10-section mobile contract and never expose `enable_editor_rtl` in Experimental settings.
  A row without a backing service shows a read-only value (the workspace sync status, where the workspace is stored) instead of a switch that changes nothing.
- The `Search` query and the `WorkspaceDrawer` filter take text through the one `EntityInputHandler` of `MobileShellView` and the shared `state::TextFieldMut` edit rules.
  A line longer than its field scrolls (`state::FieldScroll`) only as far as it must to keep the caret, or the end of the IME composition, in view.
  One `ShapedLine` for the whole field preserves bidirectional clusters and joining glyphs.
  Painting, scroll, IME bounds, and touch offsets use this layout and the same transform.
  The line sits at the start edge of the locale when it fits and scrolls when it is wider than the field.
- The bottom TabBar shows on the four tab routes only while the software keyboard is down (`MobileRoute::shows_tabbar`), as `0.27.5` `AppTabs` hides itself while `VirtualKeyboardService.visible$` is true. The accessibility tree follows the same rule.
- On the `Page` route the embedded editor in Page mode owns the bottom edge: the shell pads no bottom safe area or keyboard inset, and passes its resolved keyboard height to the editor (`set_host_ime_bottom`), so the `KeyboardToolbar` sits directly on the keyboard. In Edgeless mode the shell keeps the bottom padding, because the canvas places its controls inside the bounds it gets.
  An overlay sheet over the page (all sheets except `WorkspaceDrawer`) moves the focus from the editor to the shell, so the keyboard goes down.
  Hosts that draw the selection UI natively set it with `MobileShellView::set_native_selection_ui`; the default (`NativeSelectionUi::default()`) keeps the GPU caret, handles, and menu for Web and tests.
- Flush a `workspace_bridge/` session through `SqliteWorkspaceStore::flush_session_mutations` (`MobileWorkspaceBridge::flush_session_mutations`) so that local clocks, deletion tombstones, and `pushed_clock` advances commit together.
  `MobileShellView::connect_workspace` binds the transport and starts a one-second UI scheduler timer. The shell flushes SQLite off the UI thread, projects the result into the binding that ran the tick, repaints only when the projection changed what the shell shows, and delivers sync events to the host. The shell writes pending blobs and commits pending local changes to the old SQLite store before it replaces or detaches a connected bridge. A failed write keeps the bridge attached.
  A page that leaves the root document leaves the shell with its cached bytes, while shell-only drafts stay.
- Keep `Backlinks` outside the `Navigation("Breadcrumb")` landmark and synchronize `AccessibilityTree` on frame 1 in production builds (without `harness` feature gates in shipping views).
- Change documents only through `WorkspaceData::docs_mut`, `doc_mut`, `set_doc_crdt_update`, and `remove_doc_crdt_update`.
  Their process-wide revision stamps key the cached search hits, drawer sections, Explorer rows, editor directory snapshot, and bridge sync, so a direct write would leave them stale.
- Explorer and Home document lists mount only the rows that `row_window` / `row_window_overscan` puts inside the viewport plus overscan, and the accessibility tree publishes rows from the same cached models and windows.
- Drive all async `MobileCloudHost` (`SessionPort`, `CatalogPort`, `ServerProbePort`, `CredentialVault`, `DocumentPeer`, `BlobPort`, and fallible async `persist_enable_cloud_snapshot` / `persist_local_copy` / `drive_migration_target`) and `AuthCoordinator` / `EnableCloud` transitions with real `async fn` + `cx.spawn` (`cloud_actions.rs`, `cloud_migration_actions.rs`, `state::cloud_migration`, `state::cloud_ops`, `state::cloud_accounts`) using `cloud_request_in_flight` / generation guards, `pending_auth_mutations` replay across async auth checkout, and zero locks held across `.await`. Never introduce `Waker::noop`, synchronous poll stubs, or `panic!`/`expect`/`unwrap` in non-test `src/`.
- Persist `EnableCloudSnapshot` durably (`persist_enable_cloud_snapshot` returning `Ok(())`) before calling `create_remote`, drive `Copying -> CatchingUp -> Switching -> Cloud` (`TargetView` coverage + `release_after_commit`), and call `complete_local_copy_sign_out` only after `persist_local_copy` succeeds (`AccountScope`-wide `pending_updates_for_scope` sign-out guard and stable active-workspace index retention on `revoke_access` / sign-out).
- A move to the cloud copies every document and blob of the local workspace (`cloud_source.rs`): the shell cache, the media that the shell imported (`WorkspaceData::local_blobs`), and, for a store-backed workspace (`WorkspaceData::store_backed`), the SQLite store after a flush, including pages that no view opened. The move holds the store from its start, so a switch to another workspace does not lose it, and it stops when a store-backed workspace has no readable store. It samples again under the write fence and stops before the switch while a copied page refers to a file that it cannot read.
- The bridge writes the media that the shell imported to SQLite at once and again at each flush or tick until a write succeeds (`workspace_bridge/blobs.rs`).
- Take the server version gate (`affine_client::remote::is_supported_server_version`, `>= 0.27.5`) and the official cloud domains (`affine_client::official_cloud_base_url`, with `BuildChannel` re-exported as `MobileReleaseChannel`) from `affine-client`. Never copy them into this crate.
- While a cloud switch holds the write fence of a workspace (`MobileAppState::is_workspace_write_fenced`), the editor of that workspace is read-only, the editor save path and every document, folder, and journal write entry refuse it, and the editor reloads the stored bytes over an edit that reached it anyway. The running switch lifts the fence when it commits, fails, or stops after a cancel.
- Keep every `.rs` file at or below 800 non-test lines, zero `super::super::`, and zero `is_headless` branches.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-mobile --target wasm32-unknown-unknown
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-mobile --all-targets
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-mobile --features harness --bin mobile-harness -- audit-matrix
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-mobile --features harness --bin mobile-harness -- fps-replay
./scripts/check-invariants.sh
```

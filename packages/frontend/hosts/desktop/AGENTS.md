# Working in `packages/frontend/hosts/desktop/` (for agents)

`affine-desktop-host` is the native desktop composition root of AFFiNE.
It builds the `affine-desktop` binary: AppKit windows, each with an `affine-desktop` shell (`DesktopShellView`), over local workspaces in `affine-store` SQLite databases.

## Hard boundaries

- Depend on `affine-desktop`, `affine-client`, `affine-store`, `ui`, and `ui-tokens` only through their public APIs. Never depend on `packages/frontend/mobile` or `hosts/mobile-cloud` (`scripts/check-invariants.sh` rejects both edges).
- Keep every dependency under `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`. The library is empty on `wasm32` (`#![cfg(not(target_arch = "wasm32"))]`), so the Wasm workspace graph never reaches `tokio` or `sqlx` through this crate.
- Keep `#![forbid(unsafe_code)]`. AppKit calls belong in `packages/ui/ui/src/platform/macos/`.
- Read host time only through `ui::system_now()` (`platform::unix_ms`). Never call `SystemTime::now` or `Instant::now`.
- `src/local_host.rs` (`SqliteLocalStore`) is the `LocalDocStore` of the shell. Each local workspace is `<data>/workspaces/workspace/local/<id>.db` (`affine_store::sqlite::resolve_workspace_db_path`). `local-workspaces.json` is the allowlist, in the order of the first write, with the workspace registry, the app tabs, the explorer preferences, and the last route. Never scan the disk for `*.db` files. A deleted workspace leaves the allowlist, keeps a tombstone in the index, and keeps its database on disk.
- Document writes queue in call order and run at once on the SQLite runtime. A failed write stays at the head of the queue for the next write. The index changes in memory only after its file write succeeds. A failed index write keeps the new index pending. Reads see it. The next index change or `flush` writes it again. A deleted workspace also drops its queued writes and the route to it, and `load_blobs` opens no database outside the allowlist.
- `src/session_pool.rs` (`WorkspaceSessionPool`) holds the data directory lock and the one `SqliteLocalStore`. Every window shell writes through it, so each workspace database has one writer. An update that one window writes goes to the shell of each other window that shows the same workspace (`WorkspaceSessionPool::deliver`). That shell merges it with `DesktopDocStore::apply_stored_doc_update` and does not write it again. A workspace with a tombstone takes no more reads or writes from any window.
- `WorkspaceSessionPool::save` writes the changes of every window and runs a `FULL` WAL checkpoint. It fails unless the database file then holds every WAL frame. Cmd+N and File > New Window open another window over the same pool. Cmd+W (File > Close View) closes the peek view, else the active split view, else the active app tab (`DesktopShellView::close_view`), and else the window. A pinned active tab stays open, also as the last tab, and keeps its window open. Cmd+Shift+W, File > Close Window, and the close button (`Window::on_window_should_close`) close the window. A window closes only after its save succeeds. The databases stay open for the other windows. The last window and Cmd+Q save every window and quit. A failed save keeps the window and the unsaved changes and asks whether to close or quit without them. A quit that no window can stop still closes the databases with `WorkspaceSessionPool::close`.
- `DesktopInstanceLock` on `<data>/affine-desktop.lock` stops a second process of the same data directory.
- `src/deep_link.rs` parses `affine://` links (the release channel schemes `affine`, `affine-beta`, `affine-canary`, `affine-internal`, and `affine-dev`): `affine://authentication?method=...` and `affine://<host>/workspace/<id>[/<doc>|/all|/collection/<id>|/tag/<id>]` with `mode`, `blockIds`, and `elementIds`. It rejects links over 8 KiB, IDs over 256 bytes, more than 256 block or element IDs, and IDs with a control character, `/`, `\`, or the value `.` or `..`. The parser never keeps the sign-in payload.
- A link on the command line and an `application:openURLs:` link both go through `launch::open_target` after the shell mounts, so they open the same route, view mode, and block selection.
- The window has a transparent titlebar over full-size content. The app tab strip of the shell is the titlebar. The window buttons sit in it 16 px from the start. The strip keeps the first 82 px free for them, as the `0.27.5` app tab header does (`DesktopShellView::set_window_controls_inset`). The sidebar switch follows them in the strip, with the sidebar open or closed. A press on its empty area moves the window (`Window::start_window_move`). The menu bar has AFFiNE, File, Edit, View, and Window menus. A menu action runs on the front window after the dispatch that sent it. Edit items send the same keystroke that the editor takes. View > Quick Search opens Quick Search with the focus in its field.
- The first window reads each allowlisted database independently. If a database fails to open or decode, the host records the error and drops queued writes for that workspace. It rejects new document and blob writes and keeps the original file, allowlist, and registry entry. The next process can open the workspace after the database is repaired.
- `src/compat_electron_storage.rs` starts copying Electron workspaces (`workspaces/local/<id>/storage.db`) after the first window mounts. It skips workspaces in `deleted-workspaces` and native tombstones. The SQLite runtime uses `VACUUM INTO` on a read-only connection and checks each copy with the native reader. It also checks an unregistered copy left by an earlier process. The host publishes a complete copy, writes the index, and adds the workspace to the open windows. A locked Electron workspace can retry while the windows stay open.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-desktop-host
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p affine-desktop-host --all-targets -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-desktop-host --all-targets  # on macOS for the AppKit path
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-desktop-host -- --data-dir /tmp/affine-native
```

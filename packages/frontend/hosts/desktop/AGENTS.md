# Working in `packages/frontend/hosts/desktop/` (for agents)

`affine-desktop-host` is the native desktop composition root of AFFiNE.
It builds the `affine-desktop` binary: one AppKit window with the `affine-desktop` shell (`DesktopShellView`) over local workspaces in `affine-store` SQLite databases.

## Hard boundaries

- Depend on `affine-desktop`, `affine-client`, `affine-store`, `ui`, and `ui-tokens` only through their public APIs. Never depend on `packages/frontend/mobile` or `hosts/mobile-cloud` (`scripts/check-invariants.sh` rejects both edges).
- Keep every dependency under `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`. The library is empty on `wasm32` (`#![cfg(not(target_arch = "wasm32"))]`), so the Wasm workspace graph never reaches `tokio` or `sqlx` through this crate.
- Keep `#![forbid(unsafe_code)]`. AppKit calls belong in `packages/ui/ui/src/platform/macos/`.
- Read host time only through `ui::system_now()` (`platform::unix_ms`). Never call `SystemTime::now` or `Instant::now`.
- `src/local_host.rs` (`SqliteLocalStore`) is the `LocalDocStore` of the shell. Each local workspace is `<data>/workspaces/workspace/local/<id>.db` (`affine_store::sqlite::resolve_workspace_db_path`). `local-workspaces.json` is the allowlist, in the order of the first write, with the workspace registry, the app tabs, the explorer preferences, and the last route. Never scan the disk for `*.db` files. A deleted workspace leaves the allowlist and keeps its database on disk.
- Document writes queue in call order and run at once on the SQLite runtime. A failed write stays at the head of the queue for the next write. The index changes in memory only after its file write succeeds. A deleted workspace also drops its queued writes and the route to it, and `load_blobs` opens no database outside the allowlist.
- `Running::save` writes every change, runs a `FULL` WAL checkpoint, and fails unless the database file then holds every WAL frame. Cmd+Q, Cmd+W, the menu, and the close button of the window (`Window::on_window_should_close`) quit only after a save succeeds. A failed save keeps the window and the unsaved changes and asks whether to quit without them. A quit that no window can stop still closes the databases with `Running::close`.
- `DesktopInstanceLock` on `<data>/affine-desktop.lock` stops a second process of the same data directory.
- `src/deep_link.rs` parses `affine://` links (the release channel schemes `affine`, `affine-beta`, `affine-canary`, `affine-internal`, and `affine-dev`): `affine://authentication?method=...` and `affine://<host>/workspace/<id>[/<doc>|/all|/collection/<id>|/tag/<id>]` with `mode`, `blockIds`, and `elementIds`. It rejects links over 8 KiB, IDs over 256 bytes, more than 256 block or element IDs, and IDs with a control character, `/`, `\`, or the value `.` or `..`. The parser never keeps the sign-in payload.
- A link on the command line and an `application:openURLs:` link both go through `launch::open_target` after the shell mounts, so they open the same route, view mode, and block selection.
- The window keeps the system titlebar, because the shell keeps no room for the window buttons. AppKit moves the window from the titlebar. The menu bar has AFFiNE, File, Edit, View, and Window menus. Edit items send the same keystroke that the editor takes.

## Verification

Run inside `packages/frontend/` with root NAPI flags cleared:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-desktop-host
CARGO_ENCODED_RUSTFLAGS="" cargo clippy --locked -p affine-desktop-host --all-targets -- -D warnings
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-desktop-host --all-targets  # on macOS for the AppKit path
CARGO_ENCODED_RUSTFLAGS="" cargo run --locked -p affine-desktop-host -- --data-dir /tmp/affine-native
```

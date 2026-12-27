# Working in `packages/frontend/hosts/android/` (for agents)

This directory holds the thin Android host for AFFiNE (`affine-android-host`).
It combines a hand-written JNI Rust crate with a minimal Kotlin `SurfaceView` activity.

## Hard boundaries

- Use `../mobile-cloud` for sign-in callbacks, peer keys, shell event JSON, and the shared streaming HTTP chunk queue / flow-control table (`stream`).
- Keep zero JNA and zero UniFFI bindings.
  Export hand-written `extern "C"` JNI symbols under `#[cfg(any(target_os = "android", test, feature = "host-jni"))]` across `src/jni_audio.rs`, `src/jni_bridge.rs`, `src/jni_cloud/`, `src/jni_editor.rs`, `src/jni_interaction/`, `src/jni_islands.rs`, `src/jni_shell.rs`, and `src/jni_storage.rs`.
- `nativeCreateShellHost` also needs the default `entry` feature. It calls `jni_shell::create_shell_host` with no `ShellConfigure` hook. The hook runs on the new shell after the host attaches its platform services.
- `MainActivity` creates its host with `nativeCreateShellHost`, which mounts the `affine-mobile` `MobileShellView`; `nativeCreateHost` keeps one bare `PlaygroundView` for editor-only parity sequences. `src/runtime_root.rs` resolves the editor that owns the `InputConnection` and selection handles: the root editor, or the shell's embedded `page_editor()` while the `Page` route shows without a sheet that captures input. A non-capturing bottom dock leaves the page editor available. The shell's focused `EntityInputHandler` takes `InputConnection` text on the Search route with no sheet above it, in a built-in sheet with a field (sign-in, server, and `Members`) once the field holds `search_focus`, and in a text-taking contributed overlay while `MobileShellView::sheet_text_field_focused` is true and the focused field registers an input handler. The runtime drops text and composition edits while a sheet captures input without a focused field. `nativeHandleBack` lets the page editor close its overlay first, then runs `MobileBackCoordinator`, and returns `false` at the root route. Every bootstrap result (first start, retried start, and `retryFailedWorkspaces`) goes through `MainActivity.applyBootstrapOutcome`, which closes the bootstrap store handles and lists the checked workspaces with `nativeShellMountWorkspaces`. The `affine-mobile` `HostSyncBridge` owns the SQLite store of the one workspace that the shell shows, on the runtime of `src/shell_workspace.rs`: it mounts the workspace of the last session, else the first, through `MobileShellView::connect_workspace`, whose one-second tick commits edits (zero SQLite access without pending changes). A switch commits the shown workspace, checkpoints and closes its store, drops its cached pages, and then mounts the next one. A mount loads only the root document and `db$*` tables, each page loads when the shell opens it (a failed load retries the next time the page shows), and `nativeShellFlushWorkspace` commits edits in `onStop`. `onTrimMemory` at `TRIM_MEMORY_UI_HIDDEN` and above calls `nativeShellReleaseMemory`, which frees the block search index of the mount. `nativeIngestSharedItems` writes shares for the shown local workspace while its store is detached and then mounts it again, so the shell lists them. Cloud workspaces mount through `src/cloud/runtime/peers.rs`: the worker and the workspace session share each `LegacyDocumentPeer`, the worker keeps its socket, credentials, and timers, and the session pushes and reads events through `RuntimePeer`. Without a running `CloudRuntime` a cloud workspace mounts offline and its peer attaches at its next call once a runtime runs. `MainActivity` passes `affine://workspace/`, `share/`, and `invite/` links from `onCreate` and `onNewIntent` to `nativeShellOpenUrl`, which reads IDs only. The shell's official server is the Android server of the release channel (`PlatformKind::Android`). `onConfigurationChanged` and `onResume` pass the system dark mode to `nativeShellSetSystemDark`. `AffineSurfaceView` publishes the shell's `AccessibilityTree` (`nativeShellAccessibilityJson`, parsed by `ShellAccessibilityNode`) as virtual views through `AccessibilityNodeProvider` with stable virtual view IDs per node ID and accessibility focus (`ShellAccessibilityViews`). The shell handles Focus and Activate by node ID for Settings rows, and Activate by node ID for database controls. The provider returns false when the shell refuses an action. Only a click that the host owns, including Settings Back, can send a tap at the node center. The host sends accessibility focus events and clears focus. `ShellAccessibilityViews` sends accessibility events only while `AccessibilityManager.isEnabled` is true, so the system can clear the focus after the last service stops. A retried bootstrap reads the allowlist again while no shell workspace is mounted (`AndroidBootstrapCoordinator.retryPlan`). `ShellBootstrapState` keeps the bootstrap state of the activity: `onResume` and `onNewIntent` retry as `retryPlan` plans while no shell workspace is mounted (an incomplete outcome, an allowlist without a workspace yet, or a failed mount), at most three times in a row, and drain shares otherwise.
- Keep the main app shell free of any persistent `WebView` and free of `SurfaceHolder.lockCanvas` calls.
- Mount the live pure-Rust `PlaygroundView` (`src/editor_platform.rs`, `src/editor_runtime/mod.rs`, `src/editor_selection.rs`, `src/jni_editor.rs`, with `native_selection_ui = true`) inside `MainActivity` (`AffineSurfaceView` + `DocumentSelectionHandleView`, with `HostTextPreviewView` and the custom `Copy | Cut` capsule removed from `MainActivity`). Drive GPU document-level teardrop handles, system `android.widget.Magnifier` (API 28+), system `ActionMode.TYPE_FLOATING` (`ActionMode.Callback2.onGetContentRect` + `onPrepareActionMode` gated by Rust `action_mask`), and multi-MIME `ClipboardManager` (`ClipData.newHtmlText` carrying embedded `data-blocksuite-snapshot` + plain text) from Rust `PlaygroundView`, hiding handles/Magnifier/ActionMode whenever `documentBufferController.isAutofillFocused()` is true. Forward `MotionEvent` touch pointers (`nativeOnTouchEvent`), `InputConnection.sendKeyEvent` (`nativeOnKeyEvent`), and `FormFactor::from_android_smallest_width_dp` (`< 600` -> `Phone`, `>= 600` -> `Tablet`, Stage-1 `edgeless_readonly = true`, `database_readonly = true`).
- Enforce zero host text copy (`AffineInputConnection` reads straight from `PlatformInputHandler`), push editor mutations to `InputMethodManager.updateSelection` / `restartInput` / `updateCursorAnchorInfo`, and restart the input connection when the focused block or text field changes. Preserve exact `[start, end)` ranges in `setComposingRegion` via `replace_and_mark_text_in_range`.
  A one-direction surrounding delete at a focused text boundary sends Backspace or Delete.
  The same keys apply to focused block selections, table areas, and text selections across blocks.
  Keep selection and composition guards in the Rust runtime. Use the same surrogate scan for the live editor and the fallback buffer.
  Treat a standalone LF, CR, or CRLF commit as Return. Keep line breaks in longer text commits.
- Use `scripts/package-debug-apk.sh` to build and sign `AffineAndroidHost-debug.apk` directly with Android SDK CLI tools (`aapt2`, `kotlinc`, `d8`, `zipalign`, `apksigner`) without Gradle daemons.
  Compute teardrop handle geometry, line-midpoint grab-offset drag, UTF-16 anchor-authoritative handle ownership (`nativeApplyTextDragEndpoints`), continuous zero-length crossover inversion, off-screen hiding, line-midpoint magnifier focus, and Copy/Cut/Paste/SelectAll actions wired to `ClipboardManager` (`HostClipboard` / `AndroidClipboardAdapter`, checking `primaryClipDescription` metadata without reading `primaryClip` during draw, and writing before deleting on `Cut`) and `InputConnection.performContextMenuAction` in `src/selection.rs`, `src/ime.rs`, and `MainActivity.kt`.
  `AndroidSelectionOverlayView` fills a pre-allocated 24-float JNI buffer (`nativeFillSelectionOverlayGeometry`) and draws teardrop `Path` handles, `getSelectionPath` loupe highlights with centered focus carets, and `Copy | Cut | Paste` pills with dividers using zero per-frame allocations, zero Binder IPC in `onDraw`, and zero `SurfaceHolder.lockCanvas` calls.
- Clear the default surface canvas to light `#FAFAFC` (`DEFAULT_CLEAR_COLOR_ARGB = 0xFFFA_FAFC`) and adapt `HostTextPreviewView` text and selection colors to surface luminance.
  Preserve viewport size, display density, scroll offset, IME state, and texture generation across `surfaceDestroyed -> surfaceCreated -> surfaceChanged` recreation while gating `is_ready()` on per-generation `surfaceChanged` configuration (`configured_for_generation`).
  `SurfaceLifecycleState` models `Vulkan -> Gles3 -> CpuFallback` downgrade on device loss; the current `android_window` runtime probe returns `(false, true)` and starts on EGL/GLES3 with CPU fallback.
- Gate `AutofillManager` virtual view structure and per-field isolated value write-back at API 26 (`should_expose_autofill(sdk_int)` returns `sdk_int >= 26`, `IMPORTANT_FOR_AUTOFILL_YES` on `AffineSurfaceView`, implemented in `src/autofill.rs` and `AndroidAutofillController`).
  Never emit synthetic placeholder asterisks or spaces in `ViewStructure`, update IME only when `autofillId == focusedFieldId`, sync manual `InputConnection` edits back to the focused Autofill field via `onFocusedTextEdited`, isolate form credentials from `HostDocumentStore` and `HostTextPreviewView` via `HostDocumentBufferController`, redact sensitive values in `Debug`, and zero cached plaintext on `commit`, `cancel`, and `clear_fields`.
- Use `OnBackAnimationCallback` on API 34 and later to track and cancel a back swipe. Use `OnBackInvokedCallback` on API 33 and `onBackPressed` on earlier versions. Register a system callback only while the mounted shell or a platform overlay can handle back.
- Render PDF pages in place through `android.graphics.pdf.PdfRenderer` (`AndroidPdfPageRenderer`) with pre-validated Rust bounds, OOM cap (`4096x4096`), clamped `dpi_bucket >= 72` cache keys, and zero-Rust-heap chunked streaming `ARGB_8888 -> RGBA8` conversion with per-call JNI `ExceptionCheck` in `src/pdf.rs` and `src/jni_interaction/pdf.rs`.
- Open in-place SQLite WAL databases only from the ordered `affine-local-workspace` allowlist.
  Never scan disk `*.db` files to discover local workspaces.
- Store auth sessions in `<filesDir>/datastore/auth-sessions.preferences_pb` using `v1:<base64_iv>:<base64_ct_tag>` AES-GCM envelopes, 1970 Unix millisecond `i64` timestamps, and the persisted `auth-installation-id` key.
  `AndroidCredentialVault` (`src/cloud/vault.rs`) keeps one `auth-vault:v1:<origin>|<user ID>` entry for each account: the generation, the session epoch, and at most 32 retired epochs in plain text, and the record in an Android Keystore envelope. It checks the generation again under the DataStore file lock before each write. A Keystore key out of reach (Direct Boot, a locked device) maps to `VaultError::TemporarilyUnavailable` and never deletes an entry or a key.
  `src/cloud/legacy.rs` imports each `0.27.5` `auth-token:` entry once and keeps it for rollback. It skips an origin that has an `auth-vault:v1:<origin>|` entry or an `auth-vault:legacy-imported:<origin>` marker, and writes that marker after an import or a rejected token, so a later launch sends no probe for it; a persisted `auth-refresh-attempt:` of the same refresh token becomes the record's pending refresh.
- The shell loads server IDs from `<filesDir>/android-cloud-preferences.json` and from the legacy server list before the vault restores accounts. The Android shell keeps Home read-only until a workspace mounts. Only a verified empty probe without a local or cloud restore target can initialize a new workspace. Publish its database and the allowlist in `workspaces/local.preferences_pb` together with an exclusive rename. A later empty probe reads this list. A partial retry opens only missing stores, closes the bootstrap handles, and inserts recovered entries without replacing the active workspace. Before it queues attachment reads, the receiver records the last local mount and a fingerprint of the installation and account sessions in the manifest. Reject a new share if its destination is unknown. Before the first workspace exists, only the first store registered by that installation can accept the batch. The shell checks the writable local mount and restored accounts before it stages and commits the batch. Each SQLite write checks the fingerprint under the same file lock as vault updates. It keeps unbound and mismatched batches on disk and deletes a batch only after every item has a SQLite receipt. The cloud catalog can mount the workspace of the previous session even when no local workspace is available.
- Rust `AuthCoordinator` (`affine-client`) owns every sign-in and every refresh. Keep zero token refresh, exchange, or revoke code in Kotlin.
  `CloudHostBridge` (in `AuthDataStore.kt`) is the only host side of `src/cloud/`: one thread loops on `nativeCloudNextCall` and runs Keystore seal and open (`AuthTokenCipher`), `HttpURLConnection` requests with `ByteArray` bodies and no redirects, and `MiniWebSocket` sockets. It opens the `authorize` URL in a Custom Tab. Sign-out goes through `nativeCloudSignOut` and, after the shell stored a local copy, `nativeCloudCompleteLocalCopySignOut`; a finished sign-out closes the sockets of the account and drops its bearer token. Sign-out binds the last token of its own sign-in. Refresh uses the persisted refresh credential of that sign-in. Document peers and their sockets are keyed by `(AccountScope, workspace ID)` (`PeerKey`), and `nativeCloudDisconnectWorkspace` takes the account and the workspace. `OrderedSocket` sends the frames of each socket one at a time in order, and a socket that the server closed stops its writer thread. While a `syncPeers` event reports connected workspaces, `CloudHostBridge` calls `nativeCloudTick` once a second, which advances heartbeats, timeouts, and the reconnect backoff. The worker sends peer updates to the shell as a `peerEvent` event with the origin, the user ID, the workspace ID, and base64 payloads. A `permissionRevoked` for the whole workspace seals it, reports its `sealed` access, and closes its socket, while one for a single document keeps the workspace connected. The worker verifies socket authentication refusals with the refresh endpoint before it changes account access. It keeps pending edits and reconnects with the new token after refresh.
  The first queued opaque emit of each batch asks the cloud worker to pump its connection at once. The regular tick also drains queued emits.
  `MainActivity` declares the `affine://authentication` intent filter and passes the URL from `onCreate` and `onNewIntent` to `nativeCloudOpenUrl` unchanged without logging it. Rust accepts only the `method`, `payload`, and `server` shape and the started `state`.
  `CloudRuntime::byte_stream_port()` (bound to a specific runtime) and `active_byte_stream_port()` (wired to the active `CloudRuntime`) expose `affine_client::remote::ByteStreamPort` for streaming HTTP responses: each `open_stream(&scope, request)` looks up the live bearer token and generation of `scope`, binds only that account's bearer with zero cookies and no redirects, checks an HTTP 401 with the refresh endpoint, retries a rejected read once, and enforces pause/resume backpressure plus the 8 MiB hard buffer cap in `affine-mobile-cloud`. `AuthDataStore.kt` passes `(buffer, count)` directly to `nativeCloudStreamChunk` (`GetByteArrayRegion` prefix read, zero per-chunk `copyOf`).
- Parse legacy `https://localhost` `localStorage` probe and rollback write-back payloads through `parse_legacy_local_storage_probe` using an explicit key allowlist only.
  Block `window.indexedDB.open` and `window.indexedDB.deleteDatabase` in every probe script.
- Keep every `.rs` file at or below 800 non-test lines, and free of non-test `super::super::`. Use the host clock for cloud refresh times.

## Audio attachments

- Keep playback state in Rust. The host admits at most 32 sources and 256 MiB of source bytes.
- Keep at most 256 probe results. Evict the oldest complete result first.
- Match each callback to its scope, resource, and play IDs before it can change state.

- Read source slices through `MediaDataSource`. Decode PCM with `MediaExtractor` and `MediaCodec` on one worker.
- Admit explicit playback before it replaces the current player. Cancel probes if playback needs their cache space.

- Keep only one `MediaPlayer` active. Release audio focus as soon as playback ends or pauses.
- Update cached progress without a frame request. Wake the scope when playback state changes.
- Pause on activity stop, audio focus loss, and a noisy output change. Keep the current position for the next play.

## Shell accessibility

- Read shell accessibility values and states from their JSON fields. Keep the parser usable with the JVM parity check.
  Use the state description for other values and for expanded, collapsed, or busy states.

- A text field with a value uses no content description. Use its name as the hint from API 26.
  On API 24 and 25, add the name after a nonempty value.
  Use the name as the text when the value is empty. Mark enabled text fields as editable.

- Keep the checked flag and include its text in a custom state description.
  Use the AndroidX state description extra before API 30.

- Check the shell publish count on each frame while an accessibility service runs.
  Update the virtual views when the count changes. Throttle subtree content change events to 100 ms (`ShellAccessibilityContentThrottle`) with leading-edge emit and a single trailing flush, and cancel pending flushes on detach/destroy.
  The first root query can also get the tree.

## Verification

Always clear inherited root rustflags:

```sh
CARGO_ENCODED_RUSTFLAGS="" cargo test --locked -p affine-android-host --all-features
CARGO_ENCODED_RUSTFLAGS="" cargo build --locked -p affine-android-host --features host-jni
CARGO_ENCODED_RUSTFLAGS="" cargo check --locked -p affine-android-host --target aarch64-linux-android
```

To run the 33-sequence Kotlin-to-JNI parity harness on a host with `kotlinc` and `ANDROID_HOME`:

```sh
kotlinc -classpath "$ANDROID_JAR" -d /tmp/affine-android-kotlin \
  hosts/android/kotlin/app/affine/pro/host/MainActivity.kt \
  hosts/android/kotlin/app/affine/pro/host/LegacyLocalStorageProbe.kt \
  hosts/android/kotlin/app/affine/pro/host/AndroidBootstrapCoordinator.kt \
  hosts/android/kotlin/app/affine/pro/host/AuthDataStore.kt \
  hosts/android/kotlin/app/affine/pro/host/ShareIntentBridge.kt \
  hosts/android/kotlin/app/affine/pro/host/ShareReceiverActivity.kt \
  hosts/android/kotlin/app/affine/pro/host/ShellAccessibilityContentThrottle.kt \
  hosts/android/kotlin/app/affine/pro/host/AudioPlaybackBridge.kt \
  hosts/android/kotlin/app/affine/pro/host/AudioWaveform.kt \
  hosts/android/tests/AudioWaveformCheck.kt \
  hosts/android/tests/ImeHostParityCheck.kt
kotlin -cp "/tmp/affine-android-kotlin:$ANDROID_JAR" app.affine.pro.host.AudioWaveformCheckKt
kotlin -J-Djava.library.path="$PWD/target/debug" -cp "/tmp/affine-android-kotlin:$ANDROID_JAR" ImeHostParityCheckKt
```

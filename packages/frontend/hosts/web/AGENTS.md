# Working in `packages/frontend/hosts/web/` (for agents)

This directory holds the zero-build Web Mobile host and the `desktop/` Workbench entry for AFFiNE.
It uses plain HTML and standard ES modules with JSDoc types.
`desktop/start.js` keeps each Workbench workspace in the same IndexedDB v3 store as the Web Mobile host (`src/idb-storage.js`), passes the stored update frames to `wasm_desktop_main`, and calls `flush_web_desktop` when the page is hidden or unloaded.

`deleteBlob` deletes a blob for good. It queues a blob removal (`{ blobKey, removed: true }`) in the same per-workspace order as `putBlob`, so it takes the place of an earlier change of the key that has not started, writes after the changes that started before it, and writes before a later `putBlob` of the key. `loadBlob` returns `null` for a queued removal.

With `lazyTier1`, `openDesktopStore` reads no media at startup. It reads only the workspace root, the `db$*` and `userdata$*` tables, and the documents of `initialDocIdsByWorkspace`. `loadDocFrames`, `loadBlob`, and `listStoredDocIds` read the rest on demand. They apply the uncommitted changes of the store on top.

## Interface languages

The Web Desktop build bundles the `en` texts only (`packages/common/i18n`). `src/i18n-pools.js` (`createLanguagePoolLoader`) loads the pool file of each key that the shell names: `<base>/<code>.pool` for the shell texts and `<base>/<catalog>/<code>.pool` for a text catalog that an app root registered, where `<base>` is the manifest entry `i18n.pools` or `/pkg/i18n/`. It fetches a key only when it is `<code>` or `<catalog>/<code>` with a catalog name of 1 to 32 characters of `a-z`, `0-9`, `_`, and `-`, so no key reads a file outside `<base>`. `desktop/start.js` loads the pools of the stored language (`affine.desktop.language`) while the fonts load, before the mount, and installs `globalThis.__affineLoadLanguagePools`, which the shell calls when the user picks another language; after the load it calls `refresh_web_desktop_language`. A missing, refused, or unreachable pool keeps the `en` texts. The build writes the pools with `generate-i18n.mjs --pools-out <pkg>/i18n`.

## Empty-state illustrations

Staged builds copy the ten tracked empty-state PNGs (`packages/ui/tokens/illustrations/`) as content-hashed files (`/assets/illustrations/<name>.<theme>.<sha256_12>.png`, prefixed by `assetBaseUrl` for the mobile shell) and write the `illustrations` map into `#affine-build-manifest` and `#affine-desktop-manifest`. Local dev falls back to unhashed `/assets/illustrations/<name>.<theme>.png`. `src/worker-loader.js` (`resolveIllustrationAssetUrl`) resolves both shells' URLs, and `desktop/start.js` installs `globalThis.__affineFetchIllustration(key, requestId)` with a 15-second abort deadline and asynchronous completion via `complete_web_desktop_illustration`.

## Block search

Quick Search of the Workbench asks `searchBlocks(workspaceId, query)` of the desktop host for block hits. `desktop/start.js` imports `desktop/search-client.js` at the first search, and the client starts the module worker `desktop/search-worker.js`, which loads `search-worker.wasm` (`hosts/web-search-worker`). A page that never searches requests none of them. The manifest entry `workers.search` (`{ "script", "wasm" }`) sets their URLs. Without it, they are `search-worker.js` and `search-worker.wasm` beside `search-client.js`.

- The worker opens a workspace store only while it reads it, only in read-only transactions, at schema version 3 without creating or upgrading it, and closes it at once on `versionchange`.
- A message on `idb:${dbName}` marks the store changed. A local search first flushes the desktop store and tells the worker when the page wrote since the last search. The next search reads the clocks, then only the pages whose clock changed, 16 pages in each transaction, with a turn of the event loop between transactions. A search reconciles at most once. A search with a larger request ID stops an older search at its next step.
- The worker keeps an index snapshot of each store in the database `affine-search-cache` (object store `indexes`, key: the store database name). It never writes to a workspace store. `forgetStore` drops the index and deletes the snapshot of a deleted local workspace, and of a discarded cloud replica before its store is deleted.
- A cloud workspace has the shell workspace ID `cloud-<hash>` (`cloud_shell_workspace_id`) and searches the replica store that `desktop/cloud.js` opened for that ID, with the remote workspace ID as its root document. Without an open replica it has no store to search.
- `searchBlocks` never rejects: without Web Workers, when the worker cannot load its module, or when a search fails, it resolves `null` and Quick Search shows title results only.

## Audio playback

`desktop/start.js` installs `src/audio-client.js` as `globalThis.__affineAudioHost` before the mount (`installAudioHostBridge`), and the editor plays and decodes audio attachments through it. Without the client, audio attachments stay file cards. The Desktop CSP allows `media-src 'self' blob:` for the Blob URLs.

- Before it awaits anything, the client copies the bytes out of Wasm memory. A decode gets a copy of its own, because `decodeAudioData` detaches its buffer.

- Each open resource has one Blob URL. A close of the resource (`invalidate`, `releaseScope`, or `dispose`) stops its element and its metadata load. It also revokes the URL.

- One `HTMLAudioElement` plays at a time, with `preservesPitch`. `play()` runs in the turn of the press. A start position waits for the element metadata.

- An explicit `pause` returns the position at once. Other ends of a playback report the position once. These are a new playback, a closed resource, a refused `play()`, and a pause that the browser makes.

- All decodes share one `AudioContext`, which `dispose` closes.

- The duration comes from the element metadata, else from the decoded buffer.

- When only the waveform does not decode, the probe gives a flat waveform of 1000 points. The element still plays. This is an intended difference from `0.27.5` `audio-block.tsx:191-202`, which also shows the load error and a `Reload` button.

- The Web Mobile host does not mount the editor preview bridges, so it installs no audio client.

## Cloud transport

`createWebHttpTransport` gives `request` for complete responses and `openStream` for streamed ones. Both send same-origin requests only and follow no redirect. A transport with a credentials mode strips the credential headers of the caller. `openStream` returns `{ head, read, cancel }` at once. `head` resolves with the status and the headers, `read()` resolves each body chunk as it arrives and `null` at the end, and `cancel()` aborts the fetch, also before `head` resolves. A stream has no time limit.

`startRequest` gives the blob queue a complete response and a cancel function. Its request has a 15-second deadline.

## Storage invariants

- Keep the database name of a local space `local:${type}:${id}` (the `0.27.5` name). A cloud space with an `account` uses `${flavour}@${formatAccountScope(account)}:${type}:${id}`, so two servers or two users never share a database. The scope holds the canonical origin (lower-case scheme and host, no default port) and the user ID.
- Keep `local_seq` acknowledgements in `peerClocks` under the peer `local-seq:${accountScope}`. The pushed watermark moves only across a gap-free run of acknowledgements.

- Keep startup reads free of `getAll` over `updates`, `snapshots`, and `blobData` in the lazy mode. Find records with key cursors and read only the values that the first screen needs.
- Post `changes` messages on `idb:${dbName}` with document and blob IDs only, never frames or blob bytes.
- A cloud replica store keeps its upload state in `blobSync` by server origin.
  The replica stores the bytes and pending state with its document write. The same queue writes the receipt.
  At open, `listPendingBlobUploads` reads the pending blobs. `readBlob` checks the store before the replica asks the server.
  Each live tab reads blobs, and only the holder of the Web Lock uploads them.

- Only the holder of the Web Lock `affine:replicator:${dbName}` may start outbound cloud replication writes. Without Web Locks, replication is read-only. Local edits and IndexedDB change notifications continue.
- Keep only the cookie credential marker and session metadata in the credential vault. Commit generation comparisons and updates in one IndexedDB transaction. Use the account Web Lock when available. Bind writes and deletes to the revision of the loaded snapshot. A call without a snapshot requires one known revision since the last successful change. Keep the session revision and at most 32 retired epochs after logout. Remove the session record and credential marker.

## Hard boundaries

- Keep zero `package.json` files and zero `yarn.lock` files in `packages/frontend/hosts/`.
- Keep zero third-party npm imports in `src/*.js`. Use relative ES module imports only.
- Keep both shell Content Security Policies free of third-party script domains. Do not create script elements in host JavaScript.
- Keep permanent visual DOM in `index.html` limited to `<canvas id="app-canvas">` and `<textarea id="ime">`.

- Keep at most one `aria-hidden="true"` zero-size safe-area probe in `index.html`.
- Keep `#embed-layer` empty at rest. Strip `allow-same-origin` from every user HTML iframe.
- Open the shell sign-in flow from the one-use intent for `/sign-in`. Preserve `redirectUri`, `email`, `client`, and `error` in the intent. Run `auth-callback.html` or the shell's early callback dispatch on callback routes. Remove the query and fragment before sending a callback. A shell must check that it owns a pending flow before accepting live callbacks. Register the waiting flow with `registerFlow` before launch. Seal broadcast callbacks to its registered key with Web Crypto. Cancel the registration when the flow ends. Use a Web Lock for each cross-tab callback ID. Write an in-flight lease before the receiver calls the handler. Mark the lease as done on success. Remove the lease if the handler throws. Renew the lease while the handler holds the lock. Keep local recovery intents in session storage across reloads. Keep an intent while the receiver holds a lease. Remove the intent after a claim, a completed receipt, or expiration. Store only callback IDs, owners, states, and expiry times in shared storage. Expire the leases and receipts in 60 seconds. If a handler still owns the lock at the end of the wait, open the shell with a pending recovery intent. If Web Locks or shared storage are unavailable, use a local intent.
- Load Cloudflare Turnstile only in the isolated-origin `auth-captcha-frame.html` iframe when the server requests a challenge. Check the sending origin, window, and one-use nonce. Remove the iframe when the challenge completes or is canceled.
- Flush pending CRDT writes before any login or legacy fallback navigation. Abort navigation if the flush fails.

## CAPTCHA deployment

Serve `auth-captcha-frame.html` at the root of a dedicated HTTPS origin on a separate, cookie-free site. Authorize that hostname in the Turnstile site key. Pass `--captcha-origin` to the canary staging script. For a standalone desktop release, set `data-auth-captcha-origin` on the shell's `html` element and add that origin to its `frame-src` CSP. Serve the frame with a `frame-ancestors` response header that permits only the application origins.

The Turnstile widget requires a named origin. Only the frame on the separate hostname can use `allow-same-origin`. Keep application or user HTML off the dedicated CAPTCHA origin.

## Verification

Run the deterministic Node test suite and zero-third-party-JS gate from `packages/frontend/`:

```sh
node --test hosts/web/tests/*.test.mjs
node hosts/web/scripts/verify-zero-third-party-js.mjs
```

Run the browser tests from the repository root with Yarn dependencies and Chromium installed:

```sh
node --test packages/frontend/hosts/web/tests/*.browser.mjs
```

Set `BUILT_MOBILE_DIST` to the directory that contains the built mobile `index.html`. After building the four `blocksuite-preview` `wasm32-unknown-unknown` workers (`cargo rustc --profile wasm-worker-size --lib --crate-type cdylib`) and the main `playground` Wasm bundle (`wasm-bindgen --target web`, `--profile wasm-release-size --lib`), stage the binaries plus static fonts and run the end-to-end worker and real-browser verification scripts:

```sh
node hosts/web/scripts/stage-preview-workers.mjs /tmp/preview-wasm dev-local
node hosts/web/scripts/stage-canary-dual-shell.mjs --out /tmp/canary-static-root --wasm-dir /tmp/preview-wasm --legacy-dir "$BUILT_MOBILE_DIST"
node hosts/web/scripts/verify-preview-workers-e2e.mjs
node hosts/web/scripts/verify-idb-real-browser.mjs
node hosts/web/scripts/verify-s3-web-real-browser.mjs
node hosts/web/scripts/verify-canary-dual-shell-browser.mjs /tmp/preview-wasm
node hosts/web/scripts/verify-canary-dual-shell-e2e.mjs --out-dir /tmp/canary-e2e
```

Build `affine-web-desktop-host` for `wasm32-unknown-unknown` twice. Use `--no-default-features --features entry,web-webgpu` for the main module and `--no-default-features --features entry,web-webgl` for the fallback. Run `wasm-bindgen --target web` with `--out-name affine_desktop` and `--out-name affine_desktop_webgl`, respectively, in the same `<pkg>` directory. The boot module selects WebGL2 when the adapter probe fails, `?webgl=1` is set, or a WebGPU start failed earlier in the tab.

Put the optimized search worker at `<pkg>/search-worker.wasm` (see `hosts/web-search-worker/AGENTS.md`). Verify that the Workbench keeps created and edited documents across a reload and that Quick Search finds a typed paragraph through the search worker.

```sh
node hosts/web/scripts/verify-desktop-persistence.mjs --pkg <pkg> --out /tmp/desktop-persistence
```

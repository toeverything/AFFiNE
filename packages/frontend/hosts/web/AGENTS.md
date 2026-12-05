# Working in `packages/frontend/hosts/web/` (for agents)

This directory holds the zero-build Web Mobile host and the `desktop/` Workbench entry for AFFiNE.
It uses plain HTML and standard ES modules with JSDoc types.
`desktop/start.js` keeps each Workbench workspace in the same IndexedDB v3 store as the Web Mobile host (`src/idb-storage.js`), passes the stored update frames to `wasm_desktop_main`, and calls `flush_web_desktop` when the page is hidden or unloaded.

With `lazyTier1`, `openDesktopStore` reads no media at startup. It reads only the workspace root, the `db$*` and `userdata$*` tables, and the documents of `initialDocIdsByWorkspace`. `loadDocFrames`, `loadBlob`, and `listStoredDocIds` read the rest on demand. They apply the uncommitted changes of the store on top.

## Storage invariants

- Keep the database name of a local space `local:${type}:${id}` (the `0.27.5` name). A cloud space with an `account` uses `${flavour}@${formatAccountScope(account)}:${type}:${id}`, so two servers or two users never share a database. The scope holds the canonical origin (lower-case scheme and host, no default port) and the user ID.
- Keep `local_seq` acknowledgements in `peerClocks` under the peer `local-seq:${accountScope}`. The pushed watermark moves only across a gap-free run of acknowledgements.

- Keep startup reads free of `getAll` over `updates`, `snapshots`, and `blobData` in the lazy mode. Find records with key cursors and read only the values that the first screen needs.
- Post `changes` messages on `idb:${dbName}` with document and blob IDs only, never frames or blob bytes.

- Only the holder of the Web Lock `affine:replicator:${dbName}` may start outbound cloud replication writes. Without Web Locks, replication is read-only. Local edits and IndexedDB change notifications continue.
- Keep only the cookie credential marker and session metadata in the credential vault. Commit generation comparisons and updates in one IndexedDB transaction. Use the account Web Lock when available. Keep the session revision and at most 32 retired epochs after logout. Remove the session record and credential marker.

## Hard boundaries

- Keep zero `package.json` files and zero `yarn.lock` files in `packages/frontend/hosts/`.
- Keep zero third-party npm imports in `src/*.js`. Use relative ES module imports only.
- Keep both shell Content Security Policies free of third-party script domains. Do not create script elements in host JavaScript.
- Keep permanent visual DOM in `index.html` limited to `<canvas id="app-canvas">` and `<textarea id="ime">`.

- Keep at most one `aria-hidden="true"` zero-size safe-area probe in `index.html`.
- Keep `#embed-layer` empty at rest. Strip `allow-same-origin` from every user HTML iframe.
- Open the shell sign-in flow from the one-use intent for `/sign-in`. Run `auth-callback.html` or the shell's early callback dispatch on callback routes. Remove the query and fragment before sending a callback. A shell must check that it owns a pending flow before accepting live callbacks. Register the waiting flow with `registerFlow` before launch. Seal broadcast callbacks to its registered key with Web Crypto. Cancel the registration when the flow ends. Use the local intent when delivery has no receipt. Share callback receipt IDs across tabs and expire them in 60 seconds.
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

After building `affine-desktop` for `wasm32-unknown-unknown` and running `wasm-bindgen --target web --out-name affine_desktop` into `<pkg>`, verify that the Workbench keeps created and edited documents across a reload:

```sh
node hosts/web/scripts/verify-desktop-persistence.mjs --pkg <pkg> --out /tmp/desktop-persistence
```

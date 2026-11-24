#!/usr/bin/env node
// @ts-check

/**
 * Real-browser Headless Chromium CI gate for Canary Dual-Shell routing,
 * `@affine/mobile`-shaped legacy shell staging (`assets-manifest.json`),
 * zero-empty-IndexedDB guard on unknown/cloud workspace URLs, and same-origin
 * IndexedDB v3 CRDT persistence across WebGPU crash fallback (`native` <-> `legacy`).
 *
 * Uses the prebuilt `/tmp/preview-wasm` bundle (`playground_bg.wasm` + 4 preview
 * `.wasm` workers). `chromium-harness.mjs` owns the Chromium process group and
 * the temporary work directory.
 */

import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize, resolve } from 'node:path';

import {
  callbackPaths,
  verifyAuthAssets,
  verifyColdAuthRoutes,
} from './auth-verification.mjs';
import { createChromiumHarness, openPageTarget } from './chromium-harness.mjs';
import { stageCanaryDualShell } from './stage-canary-dual-shell.mjs';
import { verifyZeroThirdPartyJs } from './verify-zero-third-party-js.mjs';

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.wasm': 'application/wasm',
  '.ttf': 'font/ttf',
};

function parseShellCookie(cookieHeader) {
  const raw = String(cookieHeader || '');
  for (const part of raw.split(';')) {
    const [k, v] = part.trim().split('=');
    if (
      k === 'affine_shell' &&
      (v === 'native' || v === 'legacy' || v === 'desktop')
    ) {
      return v;
    }
  }
  return null;
}

const wasmDirArg = process.argv[2] || '/tmp/preview-wasm';
const harness = createChromiumHarness({ tmpPrefix: 'affine-dual-ci-' });
const legacyDistDir = join(harness.workTmp, 'legacy-mobile-dist');
const stagedRoot = join(harness.workTmp, 'static-root');
mkdirSync(join(legacyDistDir, 'js'), { recursive: true });

// Build an `@affine/mobile`-shaped dist directory (`assets-manifest.json` + `index.html` + `js/mobile-legacy.js`)
// that opens same-origin `local:workspace:<id>` IndexedDB v3 directly without Web Locks and verifies/appends CRDT updates.
writeFileSync(
  join(legacyDistDir, 'assets-manifest.json'),
  JSON.stringify(
    {
      publicPath: '/mobile-legacy/',
      css: [],
      js: ['js/mobile-legacy.js'],
      gitHash: 'ci-dual-shell',
      description: 'AFFiNE Mobile Legacy Shell',
    },
    null,
    2
  ) + '\n'
);
writeFileSync(
  join(legacyDistDir, 'index.html'),
  `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>AFFiNE Mobile Legacy</title>
  </head>
  <body>
    <div id="app"></div>
    <a id="return-native-link" href="/?shell=native">Return to Native Shell</a>
    <script type="module" src="/mobile-legacy/js/mobile-legacy.js"></script>
  </body>
</html>
`
);
writeFileSync(
  join(legacyDistDir, 'js/mobile-legacy.js'),
  `import initWasm, {
  WasmLocalDocSession,
} from '/pkg/playground.js';
import {
  addLocalWorkspaceId,
  createIdbWorkspaceStorage,
} from '/mobile/src/idb-storage.js';

let wasmReady = null;
function ensureWasm() {
  if (!wasmReady) {
    wasmReady = initWasm('/pkg/playground_bg.wasm');
  }
  return wasmReady;
}

async function readParagraphs(wsId, docId) {
  await ensureWasm();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: wsId,
  });
  try {
    const raw = await storage.getDocRaw(docId);
    if (!raw) return null;
    const session = new WasmLocalDocSession(docId, 777);
    try {
      if (raw.snapshot && raw.snapshot.byteLength > 0) {
        session.apply_update_v1(raw.snapshot);
      }
      for (const frame of raw.updates || []) {
        if (frame && frame.byteLength > 0) {
          session.apply_update_v1(frame);
        }
      }
      return JSON.parse(session.read_snapshot_json());
    } finally {
      session.free();
    }
  } finally {
    storage.close();
  }
}

async function seedWorkspaceDoc(wsId, docId, title, firstParagraph) {
  await ensureWasm();
  const initSession = new WasmLocalDocSession(docId, 101);
  let snapshotBytes;
  try {
    snapshotBytes = initSession.initialize_page(title, firstParagraph, Date.now());
  } finally {
    initSession.free();
  }
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: wsId,
  });
  try {
    await storage.pushDocUpdate({ docId, bin: snapshotBytes });
    addLocalWorkspaceId(wsId, window.localStorage);
  } finally {
    storage.close();
  }
}

async function appendLegacyParagraph(wsId, docId, text) {
  await ensureWasm();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: wsId,
  });
  try {
    const raw = await storage.getDocRaw(docId);
    if (!raw) throw new Error('Missing doc in legacy shell: ' + docId);
    const session = new WasmLocalDocSession(docId, 888);
    try {
      if (raw.snapshot && raw.snapshot.byteLength > 0) {
        session.apply_update_v1(raw.snapshot);
      }
      for (const frame of raw.updates || []) {
        if (frame && frame.byteLength > 0) {
          session.apply_update_v1(frame);
        }
      }
      const delta = session.append_paragraph(text, Date.now());
      await storage.pushDocUpdate({ docId, bin: delta });
      return JSON.parse(session.read_snapshot_json());
    } finally {
      session.free();
    }
  } finally {
    storage.close();
  }
}

const u = new URL(window.location.href);
const m = u.pathname.match(/^\\/workspace\\/([^/]+)\\/([^/]+)/);
const wsId = u.searchParams.get('workspace') || (m ? m[1] : '');
const docId = u.searchParams.get('doc') || (m ? m[2] : '');
const link = document.getElementById('return-native-link');
if (link && wsId && docId) {
  link.setAttribute(
    'href',
    '/workspace/' + encodeURIComponent(wsId) + '/' + encodeURIComponent(docId) + '?shell=native'
  );
}

window.__AFFINE_LEGACY_SHELL__ = {
  ready: true,
  shell: 'legacy',
  readParagraphs,
  seedWorkspaceDoc,
  appendLegacyParagraph,
};
`
);

const staged = stageCanaryDualShell({
  outDir: stagedRoot,
  wasmDir: wasmDirArg,
  legacyDir: legacyDistDir,
});
const zeroCheck = verifyZeroThirdPartyJs({ stageDir: staged.mobileDir });
assert.equal(zeroCheck.ok, true, zeroCheck.violations.join('; '));

function tryServeFile(rootDir, relPath, res, extraHeaders = {}) {
  const cleanRel = normalize(relPath).replace(/^\/+/, '');
  const full = resolve(rootDir, cleanRel);
  if (
    (full !== rootDir && !full.startsWith(rootDir + '/')) ||
    !existsSync(full) ||
    !statSync(full).isFile()
  ) {
    return false;
  }
  res.writeHead(200, {
    'content-type': MIME_TYPES[extname(full)] || 'application/octet-stream',
    ...extraHeaders,
  });
  res.end(readFileSync(full));
  return true;
}

const server = createServer((req, res) => {
  const url = new URL(req.url || '/', 'http://127.0.0.1');
  const pathname = url.pathname;
  const prefixMap = [
    ['/wasm/', join(stagedRoot, 'mobile/wasm')],
    ['/pkg/', join(stagedRoot, 'mobile/pkg')],
    ['/mobile/', join(stagedRoot, 'mobile')],
    ['/mobile-legacy/', join(stagedRoot, 'mobile-legacy')],
  ];
  for (const [prefix, dir] of prefixMap) {
    if (pathname.startsWith(prefix)) {
      const rel = pathname.slice(prefix.length);
      if (!tryServeFile(dir, rel, res)) {
        res.writeHead(404);
        res.end('not found');
      }
      return;
    }
  }

  const qShell = url.searchParams.get('shell');
  const explicitShell =
    qShell === 'native' || qShell === 'legacy' || qShell === 'desktop'
      ? qShell
      : null;
  const cookieShell = parseShellCookie(req.headers.cookie);
  const shell = explicitShell || cookieShell || 'native';
  const shellRoot =
    shell === 'legacy'
      ? join(stagedRoot, 'mobile-legacy')
      : shell === 'desktop'
        ? stagedRoot
        : join(stagedRoot, 'mobile');
  /** @type {Record<string, string>} */
  const headers = {
    'cache-control': 'no-store',
    vary: 'User-Agent, Cookie',
  };
  if (explicitShell) {
    headers['set-cookie'] =
      `affine_shell=${explicitShell}; Path=/; Max-Age=2592000; SameSite=Lax`;
  }
  if (pathname !== '/' && tryServeFile(shellRoot, pathname, res, headers)) {
    return;
  }
  if (!tryServeFile(shellRoot, 'index.html', res, headers)) {
    res.writeHead(404);
    res.end('not found');
  }
});

await new Promise(resolveListen =>
  server.listen(0, '127.0.0.1', resolveListen)
);
const addr = server.address();
const port = typeof addr === 'object' && addr ? addr.port : 0;
const baseUrl = `http://127.0.0.1:${port}`;

/** @type {WebSocket[]} */
const openSockets = [];

async function connectTab(wsDebuggerUrl, label = 'tab') {
  const ws = new WebSocket(wsDebuggerUrl);
  openSockets.push(ws);
  await new Promise((ok, fail) => {
    const timer = setTimeout(
      () => fail(new Error(`CDP WebSocket open timed out (${label})`)),
      10000
    );
    ws.addEventListener(
      'open',
      () => {
        clearTimeout(timer);
        ok();
      },
      { once: true }
    );
    ws.addEventListener(
      'error',
      err => {
        clearTimeout(timer);
        fail(
          new Error(
            `CDP WebSocket error (${label}): ${String(err?.message || err)}`
          )
        );
      },
      { once: true }
    );
  });
  let nextId = 1;
  const pending = new Map();
  const loads = new EventTarget();
  let mainFrame;
  /** @type {Array<{ url: string, status: number }>} */
  const responses = [];
  ws.addEventListener('close', () => {
    for (const [id, entry] of pending.entries()) {
      pending.delete(id);
      entry.fail(new Error(`CDP WebSocket closed during ${entry.stage}`));
    }
  });
  ws.addEventListener('message', ev => {
    const msg = JSON.parse(String(ev.data));
    if (msg.id && pending.has(msg.id)) {
      const { ok, fail, stage } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) fail(new Error(`CDP [${stage}]: ${msg.error.message}`));
      else ok(msg.result);
    } else if (
      msg.method === 'Page.frameNavigated' &&
      !msg.params.frame.parentId
    ) {
      mainFrame = msg.params.frame;
    } else if (
      msg.method === 'Page.lifecycleEvent' &&
      msg.params.name === 'load'
    ) {
      const { frameId, loaderId } = msg.params;
      if (mainFrame?.id === frameId && mainFrame.loaderId === loaderId) {
        loads.dispatchEvent(new CustomEvent('load', { detail: mainFrame }));
      }
    } else if (msg.method === 'Network.responseReceived') {
      responses.push({
        url: msg.params.response.url,
        status: msg.params.response.status,
      });
    }
  });
  const send = (method, params = {}, stage = method, timeoutMs = 15000) =>
    new Promise((ok, fail) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        if (pending.has(id)) {
          pending.delete(id);
          fail(
            new Error(`CDP [${stage}] ${method} timed out after ${timeoutMs}ms`)
          );
        }
      }, timeoutMs);
      pending.set(id, {
        stage,
        ok: val => {
          clearTimeout(timer);
          ok(val);
        },
        fail: err => {
          clearTimeout(timer);
          fail(err);
        },
      });
      ws.send(JSON.stringify({ id, method, params }));
    });
  await send('Page.enable', {}, `${label}:Page.enable`);
  await send('Runtime.enable', {}, `${label}:Runtime.enable`);
  await send('Network.enable', {}, `${label}:Network.enable`);
  mainFrame = (await send('Page.getFrameTree')).frameTree.frame;
  await send('Page.setLifecycleEventsEnabled', { enabled: true });

  // A load belongs to a specific document. Ignore the old document and any
  // intermediate document that redirects before the shell can start.
  async function afterNavigation(action, matchUrl, stage) {
    const previousLoader = mainFrame.loaderId;
    const listeners = new AbortController();
    let timer;
    try {
      const loaded = new Promise((resolve, reject) => {
        timer = setTimeout(() => {
          reject(
            new Error(
              `CDP [${stage}]: timed out waiting for the next page load`
            )
          );
        }, 15000);
        const options = { signal: listeners.signal };
        loads.addEventListener(
          'load',
          event => {
            const frame = /** @type {CustomEvent} */ (event).detail;
            if (
              frame.loaderId !== previousLoader &&
              matchUrl(new URL(frame.url))
            ) {
              resolve(frame);
            }
          },
          options
        );
        ws.addEventListener(
          'close',
          () => {
            reject(new Error(`CDP WebSocket closed during ${stage}`));
          },
          options
        );
      });
      await Promise.all([loaded, Promise.resolve().then(action)]);
    } finally {
      clearTimeout(timer);
      listeners.abort();
    }
  }

  function navigate(url, stage = `${label}:navigate`) {
    const requested = new URL(url);
    const callback = callbackPaths.includes(requested.pathname);
    const matchUrl = loaded =>
      loaded.origin === requested.origin &&
      (callback
        ? loaded.pathname === '/'
        : loaded.pathname === requested.pathname &&
          loaded.search === requested.search);
    return afterNavigation(
      async () => {
        const result = await send('Page.navigate', { url }, stage);
        if (result.errorText) {
          throw new Error(`CDP [${stage}]: ${result.errorText}`);
        }
      },
      matchUrl,
      stage
    );
  }

  const evalJs = async (
    expression,
    stage = `${label}:evalJs`,
    awaitPromise = true
  ) => {
    const res = await send(
      'Runtime.evaluate',
      {
        expression,
        awaitPromise,
        returnByValue: true,
      },
      stage
    );
    if (res.exceptionDetails) {
      throw new Error(
        `Browser eval [${stage}] failed: ${JSON.stringify(res.exceptionDetails)}`
      );
    }
    return res.result?.value;
  };
  return {
    navigate,
    afterNavigation,
    reload: () =>
      afterNavigation(
        () => send('Page.reload'),
        () => true,
        `${label}:reload`
      ),
    evalJs,
    responses,
  };
}

async function waitFor(evalJs, expr, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await evalJs(expr)) return;
    await new Promise(r => setTimeout(r, 40));
  }
  throw new Error(`Timed out waiting for: ${expr}`);
}

try {
  const debugPort = await harness.launchChromium();
  const tabAInfo = await openPageTarget(debugPort);
  const tabA = await connectTab(tabAInfo.webSocketDebuggerUrl, 'tabA');

  await verifyAuthAssets(baseUrl, '/mobile');
  await verifyColdAuthRoutes(
    {
      send: (method, params) =>
        method === 'Page.reload'
          ? tabA.reload()
          : tabA.navigate(params.url, 'tabA:cold-auth'),
      evalJs: tabA.evalJs,
    },
    baseUrl,
    waitFor
  );

  // 1. Navigating to an unknown/cloud workspace URL on Native Shell MUST NOT create an empty IndexedDB.
  console.log(
    '[phase 1/4] verify unknown/cloud workspace URL creates zero empty IndexedDBs'
  );
  await tabA.navigate(
    `${baseUrl}/workspace/cloud-unregistered-ws/doc-404?shell=native`,
    'phase1:navigate-unregistered'
  );
  await waitFor(
    expr => tabA.evalJs(expr, 'phase1:wait-host-boot'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.selectionOverlay && !document.getElementById("boot"))'
  );
  const missingWsCheck = await tabA.evalJs(
    `(async () => {
    const dbs = await indexedDB.databases();
    return {
      dbNames: dbs.map(d => d.name),
      hasSession: Boolean(window.__AFFINE_WEB_HOST__.activeDocSession),
    };
  })()`,
    'phase1:check-idb'
  );
  assert.deepEqual(
    missingWsCheck.dbNames,
    [],
    `Unregistered cloud workspace URL must create 0 IndexedDB databases, got ${JSON.stringify(missingWsCheck.dbNames)}`
  );
  assert.equal(missingWsCheck.hasSession, false);

  // 2. Open Tab B on `?shell=legacy`, seed an initialized BlockSuite v3 workspace & document,
  //    and verify Tab A's cookie-immune `/wasm/*` and `/pkg/*` lazy fetches stay 200 OK while `affine_shell=legacy` is set!
  console.log(
    '[phase 2/4] seed legacy IndexedDB v3 workspace & verify cookie-immune /wasm + /pkg fetches'
  );
  const newTarget = await openPageTarget(debugPort);
  const tabB = await connectTab(newTarget.webSocketDebuggerUrl, 'tabB');
  await tabB.navigate(`${baseUrl}/?shell=legacy`);
  await waitFor(
    tabB.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)'
  );
  await tabB.evalJs(
    `window.__AFFINE_LEGACY_SHELL__.seedWorkspaceDoc('ws-ci-dual', 'doc-1', 'Dual Shell CI', 'Para 1: Seeded')`
  );

  const lazyUnderLegacyCookie = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    const pdfWasm = h.workerLoader.resolveWorkerAssets('pdf').wasm;
    const r1 = await fetch(pdfWasm, { credentials: 'same-origin' });
    const r2 = await fetch('/pkg/playground_bg.wasm', { credentials: 'same-origin' });
    return {
      cookie: document.cookie,
      pdfStatus: r1.status,
      pdfBytes: (await r1.arrayBuffer()).byteLength,
      pkgStatus: r2.status,
      pkgBytes: (await r2.arrayBuffer()).byteLength,
    };
  })()`);
  assert.ok(lazyUnderLegacyCookie.cookie.includes('affine_shell=legacy'));
  assert.equal(lazyUnderLegacyCookie.pdfStatus, 200);
  assert.ok(lazyUnderLegacyCookie.pdfBytes > 10 * 1024);
  assert.equal(lazyUnderLegacyCookie.pkgStatus, 200);
  assert.ok(lazyUnderLegacyCookie.pkgBytes > 10 * 1024);

  // 3. Open `/workspace/ws-ci-dual/doc-1?shell=native`, edit in WasmLocalDocSession,
  //    inject 2 WebGPU `uncapturederror` crashes -> flushBeforeNavigation -> `?shell=legacy`
  //    -> append in legacy -> Return to Native Shell -> verify all 3 paragraphs!
  console.log(
    '[phase 3/4] native edit -> 2x WebGPU loss fallback -> legacy append'
  );
  await tabA.navigate(
    `${baseUrl}/workspace/ws-ci-dual/doc-1?shell=native`,
    'phase3:navigate-native'
  );
  await waitFor(
    expr => tabA.evalJs(expr, 'phase3:wait-native-session'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))'
  );
  const initialParagraphs = await tabA.evalJs(
    'window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs',
    'phase3:read-seeded-snapshot'
  );
  assert.deepEqual(initialParagraphs, ['Para 1: Seeded']);

  await tabA.evalJs(
    `(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    await h.activeDocSession.appendParagraph('Para 2: Native Before Crash');
    const listeners = [];
    let recoverOnce = true;
    const makeFakeDevice = () => ({
      addEventListener(type, fn) {
        if (type === 'uncapturederror') listeners.push(fn);
      },
    });
    const recoveryOpts = {
      tryRebuildWebGpu: () => {
        if (recoverOnce) {
          recoverOnce = false;
          h.bindWebGpuDevice(makeFakeDevice(), recoveryOpts);
          return true;
        }
        return false;
      },
      tryWebGl2Fallback: () => false,
    };
    h.bindWebGpuDevice(makeFakeDevice(), recoveryOpts);
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        unsub();
        reject(
          new Error(
            'Timed out waiting for first WebGPU rebuild subscription: ' +
              JSON.stringify({
                state: h.gpuRecovery.getState(),
                listeners: listeners.length,
              })
          )
        );
      }, 5000);
      const unsub = h.gpuRecovery.subscribe(st => {
        if (st.restoreCount >= 1 && st.status === 'ready' && listeners.length >= 2) {
          clearTimeout(timer);
          unsub();
          resolve();
        }
      });
      listeners[0]({ error: new Error('gpu-loss-1') });
    });
    window.triggerSecondGpuLoss = () => listeners[1]({ error: new Error('gpu-loss-2') });
  })()`,
    'phase3:recover-first-webgpu-loss'
  );
  await tabA.afterNavigation(
    () =>
      tabA.evalJs(
        'window.triggerSecondGpuLoss()',
        'phase3:trigger-fallback',
        false
      ),
    url => url.origin === baseUrl && url.searchParams.get('shell') === 'legacy',
    'phase3:load-legacy-fallback'
  );

  await waitFor(
    expr => tabA.evalJs(expr, 'phase3:wait-legacy-fallback'),
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)'
  );
  const afterFallbackSnap = await tabA.evalJs(
    `window.__AFFINE_LEGACY_SHELL__.appendLegacyParagraph('ws-ci-dual', 'doc-1', 'Para 3: Appended In Legacy')`,
    'phase3:append-in-legacy'
  );
  assert.deepEqual(afterFallbackSnap.paragraphs, [
    'Para 1: Seeded',
    'Para 2: Native Before Crash',
    'Para 3: Appended In Legacy',
  ]);

  console.log(
    '[phase 4/4] return to native shell & verify CRDT round-trip + createIfMissing'
  );
  await tabA.afterNavigation(
    () =>
      tabA.evalJs(
        'document.getElementById("return-native-link").click()',
        'phase4:click-return-native',
        false
      ),
    url => url.origin === baseUrl && url.searchParams.get('shell') === 'native',
    'phase4:load-native-return'
  );
  await waitFor(
    expr => tabA.evalJs(expr, 'phase4:wait-native-return'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))'
  );
  const mainParas = await tabA.evalJs(
    `window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs`,
    'phase4:read-main-paras'
  );
  assert.deepEqual(mainParas, [
    'Para 1: Seeded',
    'Para 2: Native Before Crash',
    'Para 3: Appended In Legacy',
  ]);

  await tabA.navigate(
    `${baseUrl}/workspace/ws-ci-dual/doc-2-created-in-native?shell=native&create=1&title=Native%20Created&firstParagraph=Para%20A%3A%20Created%20Via%20Route`,
    'phase4:navigate-create-route'
  );
  await waitFor(
    expr => tabA.evalJs(expr, 'phase4:wait-created-route-session'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocId === "doc-2-created-in-native" && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))'
  );
  const createdRouteParas = await tabA.evalJs(
    `window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs`,
    'phase4:read-created-route-paras'
  );
  assert.deepEqual(createdRouteParas, ['Para A: Created Via Route']);

  // Dual-tab real-Chromium IndexedDB race: both `tabA` and `tabB` read `doc-race-browser`
  // as missing (`null`) before either writes, then concurrently invoke `createIfMissing`
  // with distinct initial content. Verify only ONE update is persisted, both tabs load
  // the winning content, and a fresh reload preserves the same content.
  await tabB.navigate(
    `${baseUrl}/workspace/ws-ci-dual/doc-1?shell=native`,
    'phase4:tabB-navigate-native'
  );
  await waitFor(
    expr => tabB.evalJs(expr, 'phase4:wait-tabB-native-session'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))'
  );

  const armRaceScript = (title, para) => `(() => {
    const h = window.__AFFINE_WEB_HOST__;
    const origGetRaw = h.workspaceStorage.getDocRaw.bind(h.workspaceStorage);
    window.__raceEnteredGetRaw = false;
    window.__releaseRaceGetRaw = null;
    h.workspaceStorage.getDocRaw = async docId => {
      const res = await origGetRaw(docId);
      if (docId === 'doc-race-browser' && !window.__raceEnteredGetRaw) {
        window.__raceEnteredGetRaw = true;
        await new Promise(r => {
          window.__releaseRaceGetRaw = r;
        });
      }
      return res;
    };
    window.__raceOpenPromise = h.openDoc('doc-race-browser', {
      createIfMissing: {
        title: ${JSON.stringify(title)},
        firstParagraph: ${JSON.stringify(para)},
      },
    });
    return true;
  })()`;

  await Promise.all([
    tabA.evalJs(
      armRaceScript('Browser Title A', 'Para Browser A'),
      'phase4:arm-tabA-race'
    ),
    tabB.evalJs(
      armRaceScript('Browser Title B', 'Para Browser B'),
      'phase4:arm-tabB-race'
    ),
  ]);
  await waitFor(
    expr => tabA.evalJs(expr, 'phase4:wait-tabA-getraw'),
    'Boolean(window.__raceEnteredGetRaw && typeof window.__releaseRaceGetRaw === "function")'
  );
  await waitFor(
    expr => tabB.evalJs(expr, 'phase4:wait-tabB-getraw'),
    'Boolean(window.__raceEnteredGetRaw && typeof window.__releaseRaceGetRaw === "function")'
  );

  const [tabARaceRes, tabBRaceRes] = await Promise.all([
    tabA.evalJs(
      `(async () => {
        window.__releaseRaceGetRaw();
        const s = await window.__raceOpenPromise;
        const raw = await window.__AFFINE_WEB_HOST__.workspaceStorage.getDocRaw('doc-race-browser');
        return {
          paragraphs: s.getSnapshot().paragraphs,
          updateCount: raw ? raw.updates.length : 0,
        };
      })()`,
      'phase4:finish-tabA-race'
    ),
    tabB.evalJs(
      `(async () => {
        window.__releaseRaceGetRaw();
        const s = await window.__raceOpenPromise;
        const raw = await window.__AFFINE_WEB_HOST__.workspaceStorage.getDocRaw('doc-race-browser');
        return {
          paragraphs: s.getSnapshot().paragraphs,
          updateCount: raw ? raw.updates.length : 0,
        };
      })()`,
      'phase4:finish-tabB-race'
    ),
  ]);
  assert.equal(tabARaceRes.updateCount, 1);
  assert.equal(tabBRaceRes.updateCount, 1);
  assert.deepEqual(tabARaceRes.paragraphs, tabBRaceRes.paragraphs);
  assert.ok(
    tabARaceRes.paragraphs[0] === 'Para Browser A' ||
      tabARaceRes.paragraphs[0] === 'Para Browser B'
  );

  await tabA.navigate(
    `${baseUrl}/workspace/ws-ci-dual/doc-race-browser?shell=native`,
    'phase4:reload-race-doc'
  );
  await waitFor(
    expr => tabA.evalJs(expr, 'phase4:wait-reloaded-race-doc'),
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocId === "doc-race-browser" && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))'
  );
  const reloadedRaceParas = await tabA.evalJs(
    `window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs`,
    'phase4:read-reloaded-race-doc'
  );
  assert.deepEqual(reloadedRaceParas, tabARaceRes.paragraphs);

  const finalNativeParagraphs = {
    mainParas,
    createdParas: createdRouteParas,
  };

  const badResponses = tabA.responses.filter(
    r => r.status >= 400 && !r.url.endsWith('/favicon.ico')
  );
  assert.deepEqual(badResponses, []);

  console.log(
    'ALL CANARY DUAL-SHELL REAL-BROWSER CI CHECKS PASSED:',
    JSON.stringify({
      shellBuildId: staged.shellBuildId,
      zeroEmptyIdbOnUnknownWorkspace: true,
      paragraphs: finalNativeParagraphs.mainParas,
    })
  );
} finally {
  for (const s of openSockets) {
    try {
      s.close();
    } catch {
      // ignore
    }
  }
  server.close();
  await harness.close();
}

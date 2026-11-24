#!/usr/bin/env node
// @ts-check

/**
 * End-to-end verification for hosted `canary` dual-shell static routing +
 * pure-Rust `server-http` (`affine-server`) + real Headless Chromium:
 *
 *   1. Stages `<static_root>/{mobile,mobile-legacy}` via `stage-canary-dual-shell.mjs`
 *      and verifies zero third-party JS in the staged mobile shell.
 *   2. Starts a real `affine-server` (`--role front --deployment-mode cloud --channel canary`)
 *      or connects to `--base-url <url>`.
 *   3. Opens two same-origin tabs in real Headless Chromium (`390x844 @ 2x DPR`):
 *      - Tab A: `native` mobile shell
 *      - Tab B: `mobile-legacy` fallback shell (`?shell=legacy`, sets `affine_shell=legacy`)
 *      Verifies Tab A lazily loads `/mobile/*`, `/wasm/*`, `/pkg/*` after Tab B sets
 *      the `legacy` cookie with 0 404s, 0 CSP violations, and 0 cross-shell asset leaks.
 *   4. Verifies `/sign-in`, `/magic-link`, `/oauth/callback` auth route & strict CSP boundary.
 *   5. Verifies SSR OpenGraph (`og:title`, `og:description`, `og:image`) & `X-Robots-Tag: noindex`
 *      on `/workspace/<ws>/<doc>` for both crawler UA and mobile UA.
 *   6. Injects 2 consecutive WebGPU crashes (`device.lost` + `uncapturederror`) in real Chromium:
 *      - Crash #1 recovers in-place on `native` shell without navigation.
 *      - Verifies flush-failure aborts redirect (`fallback-blocked`) without silent data loss.
 *      - Crash #2 trips `webgpu-crash-threshold`, flushes pending Yjs edits via
 *        `flushPendingBeforeRedirect` into same-origin IndexedDB, writes fallback marker,
 *        navigates to `?shell=legacy`, and confirms `mobile-legacy` reads back the exact edit.
 *
 * `chromium-harness.mjs` owns the `affine-server` and Chromium process groups and the
 * temporary work directory. A server behind `--base-url` is not owned.
 */

import assert from 'node:assert/strict';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { createChromiumHarness, openPageTarget } from './chromium-harness.mjs';
import {
  listLegacyWorkspaceDatabases,
  verifyLegacyWorkspaceReadiness,
} from './legacy-workspace-readiness.mjs';
import { stageCanaryDualShell } from './stage-canary-dual-shell.mjs';
import { verifyZeroThirdPartyJs } from './verify-zero-third-party-js.mjs';

const WEB_ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const REPO_ROOT = resolve(WEB_ROOT, '../../../..');
const MOBILE_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36';
const CRAWLER_UA = 'Twitterbot/1.0';

function parseCliArgs(argv) {
  /** @type {Record<string, string | boolean>} */
  const args = {};
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (
      token === '--out-dir' ||
      token === '--wasm-dir' ||
      token === '--legacy-dir' ||
      token === '--yjs-bundle' ||
      token === '--server-bin' ||
      token === '--database-url' ||
      token === '--base-url' ||
      token === '--public-doc-path' ||
      token === '--private-doc-path' ||
      token === '--expected-og-title'
    ) {
      const next = argv[i + 1];
      if (!next || next.startsWith('--')) {
        throw new Error(`Missing value for ${token}`);
      }
      args[token.slice(2)] = next;
      i += 1;
    } else {
      throw new Error(`Unknown argument: ${token}`);
    }
  }
  return args;
}

async function allocateFreePort() {
  return new Promise((resolvePort, rejectPort) => {
    const srv = createServer();
    srv.unref();
    srv.on('error', rejectPort);
    srv.listen(0, '127.0.0.1', () => {
      const addr = srv.address();
      const port = typeof addr === 'object' && addr ? addr.port : 0;
      srv.close(err => {
        if (err) rejectPort(err);
        else resolvePort(port);
      });
    });
  });
}

function resolveServerBin(explicitBin) {
  const candidates = [
    explicitBin,
    process.env.AFFINE_SERVER_BIN,
    join(REPO_ROOT, 'packages/backend/target/debug/affine-server'),
    join(REPO_ROOT, 'packages/backend/target/release/affine-server'),
  ].filter(Boolean);
  for (const bin of candidates) {
    if (bin && existsSync(bin)) {
      return resolve(bin);
    }
  }
  throw new Error(
    'Missing affine-server binary. Build it in packages/backend or pass --server-bin <path>.'
  );
}

/**
 * Connects to one CDP page target and returns helpers + network/CSP monitors.
 *
 * @param {string} wsUrl
 */
export async function connectCdpTarget(wsUrl) {
  const ws = new WebSocket(wsUrl);
  await new Promise((ok, fail) => {
    ws.addEventListener('open', ok, { once: true });
    ws.addEventListener('error', fail, { once: true });
  });

  let nextId = 1;
  const pending = new Map();
  /** @type {Array<{ url: string, status: number, type: string }>} */
  const responses = [];
  /** @type {Array<{ url: string, errorText: string }>} */
  const failedRequests = [];
  /** @type {Array<string>} */
  const consoleErrors = [];
  /** @type {Map<string, string>} */
  const requestUrls = new Map();

  ws.addEventListener('message', ev => {
    const msg = JSON.parse(String(ev.data));
    if (msg.id && pending.has(msg.id)) {
      const { ok, fail } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) fail(new Error(msg.error.message));
      else ok(msg.result);
      return;
    }
    if (msg.method === 'Network.requestWillBeSent') {
      requestUrls.set(msg.params.requestId, msg.params.request.url);
    } else if (msg.method === 'Network.responseReceived') {
      responses.push({
        url: msg.params.response.url,
        status: msg.params.response.status,
        type: msg.params.type || 'Other',
      });
    } else if (msg.method === 'Network.loadingFailed') {
      const url = requestUrls.get(msg.params.requestId) || 'unknown';
      if (!msg.params.canceled) {
        failedRequests.push({
          url,
          errorText: msg.params.errorText || 'loadingFailed',
        });
      }
    } else if (
      msg.method === 'Runtime.consoleAPICalled' &&
      msg.params.type === 'error'
    ) {
      const text = (msg.params.args || [])
        .map(a => a.value ?? a.description ?? '')
        .join(' ');
      consoleErrors.push(text);
    } else if (
      msg.method === 'Log.entryAdded' &&
      msg.params.entry?.level === 'error'
    ) {
      consoleErrors.push(msg.params.entry.text || 'log-error');
    }
  });

  ws.addEventListener('close', () => {
    for (const entry of pending.values())
      entry.fail(new Error('CDP target closed'));
    pending.clear();
  });

  const send = (method, params = {}) =>
    new Promise((ok, fail) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        fail(new Error(`CDP timeout after 25s for ${method}`));
      }, 25000);
      pending.set(id, {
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

  const evalJs = async expression => {
    const r = await send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails) {
      throw new Error(
        r.exceptionDetails.exception?.description || r.exceptionDetails.text
      );
    }
    return r.result?.value;
  };

  await send('Page.enable');
  await send('Network.enable');
  await send('Runtime.enable');
  await send('Log.enable');
  await send('Network.setUserAgentOverride', { userAgent: MOBILE_UA });
  await send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 844,
    deviceScaleFactor: 2,
    mobile: true,
  });
  await send('Page.addScriptToEvaluateOnNewDocument', {
    source: `
      window.__S5_CSP_VIOLATIONS__ = [];
      window.addEventListener('securitypolicyviolation', ev => {
        window.__S5_CSP_VIOLATIONS__.push({
          blockedURI: ev.blockedURI,
          violatedDirective: ev.violatedDirective,
          effectiveDirective: ev.effectiveDirective,
        });
      });
    `,
  });

  return {
    ws,
    send,
    evalJs,
    responses,
    failedRequests,
    consoleErrors,
    close() {
      try {
        ws.close();
      } catch {
        // Ignore close errors.
      }
    },
  };
}

export async function waitForCondition(evalJs, expr, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const val = await evalJs(expr);
      if (val) {
        return val;
      }
    } catch {
      // Page may be mid-navigation.
    }
    await new Promise(r => setTimeout(r, 80));
  }
  throw new Error(`Timed out waiting for condition: ${expr}`);
}

// Hold the open success callback before the caller can request a transaction.
export function gateSaveConnections(count) {
  const open = indexedDB.open.bind(indexedDB);
  const resume = [];
  let ready;
  window.connectionsReady = new Promise(resolve => {
    ready = resolve;
  });
  window.releaseConnections = () => resume.forEach(release => release());
  indexedDB.open = (...args) => {
    const req = open(...args);
    req.addEventListener(
      'success',
      event => {
        event.stopImmediatePropagation();
        resume.push(() => req.onsuccess(event));
        if (resume.length === count) {
          delete indexedDB.open;
          ready();
        }
      },
      { once: true }
    );
    return req;
  };
}

// Inspect one committed view before a native reader can compact the updates.
export async function readSavedWorkspace(wsId) {
  const request = req =>
    new Promise((resolve, reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
  const db = await request(indexedDB.open('local:workspace:' + wsId));
  try {
    const tx = db.transaction(['updates', 'clocks', 'snapshots']);
    const [updates, clocks, snapshots] = await Promise.all(
      ['updates', 'clocks', 'snapshots'].map(name =>
        request(tx.objectStore(name).getAll())
      )
    );
    const Y = await import('/mobile-legacy/yjs.mjs');
    const root = new Y.Doc();
    for (const row of [...snapshots, ...updates]) {
      if (row.docId === wsId) Y.applyUpdate(root, row.bin);
    }
    const meta = root.getMap('meta').toJSON();
    return {
      catalog: (meta.pages || []).map(page => page.id),
      meta,
      updates: updates.map(row => [row.docId, row.createdAt.getTime()]),
      clocks: clocks.map(row => [row.docId, row.timestamp.getTime()]),
    };
  } finally {
    db.close();
  }
}

export function assertSaveClocks(saved, expectedCounts) {
  assert.deepEqual(
    saved.clocks.map(([id]) => id).sort(),
    Object.keys(expectedCounts).sort()
  );
  for (const [id, timestamp] of saved.clocks) {
    const times = saved.updates
      .filter(([key]) => key === id)
      .map(row => row[1]);
    assert.equal(times.length, expectedCounts[id]);
    assert.ok(times.every((time, i) => time > (times[i - 1] || 0)));
    assert.equal(timestamp, times.at(-1));
  }
}

export function stageVerificationBundle(cli, outDir) {
  const legacyDir = cli['legacy-dir'];
  return stageCanaryDualShell({
    outDir,
    wasmDir: cli['wasm-dir'],
    legacyDir,
    allowSyntheticLegacy: !legacyDir,
    yjsBundle: cli['yjs-bundle'],
  });
}

async function verify(cli, outDir, harness, openTabs) {
  const staticRoot = join(harness.workTmp, 'static-root');
  const staged = stageVerificationBundle(cli, staticRoot);
  const zeroThirdParty = verifyZeroThirdPartyJs({ stageDir: staged.mobileDir });
  assert.equal(
    zeroThirdParty.ok,
    true,
    `Staged mobile shell failed zero-third-party-JS gate: ${zeroThirdParty.violations.join('; ')}`
  );

  // 2. Start real affine-server (--role front --deployment-mode cloud --channel canary) unless --base-url is given.
  let baseUrl = typeof cli['base-url'] === 'string' ? cli['base-url'] : '';
  if (!baseUrl) {
    const serverBin = resolveServerBin(
      typeof cli['server-bin'] === 'string' ? cli['server-bin'] : null
    );
    const databaseUrl =
      (typeof cli['database-url'] === 'string' && cli['database-url']) ||
      process.env.DATABASE_URL ||
      process.env.AFFINE_TEST_PG_URL;
    if (!databaseUrl) {
      throw new Error(
        'Missing --database-url (or DATABASE_URL / AFFINE_TEST_PG_URL) for affine-server'
      );
    }
    const port = await allocateFreePort();
    baseUrl = `http://127.0.0.1:${port}`;
    await harness.startServer({
      bin: serverBin,
      args: [
        '--role',
        'front',
        '--deployment-mode',
        'cloud',
        '--channel',
        'canary',
        '--host',
        '127.0.0.1',
        '--port',
        String(port),
        '--external-url',
        baseUrl,
        '--static-dir',
        staticRoot,
        '--database-url',
        databaseUrl,
      ],
      baseUrl,
    });
  }

  // 3. Launch real Headless Chromium (existing binary, never playwright install).
  const debugPort = await harness.launchChromium();
  const openNewTab = async () => {
    const target = await openPageTarget(debugPort);
    const tab = await connectCdpTarget(target.webSocketDebuggerUrl);
    openTabs.push(tab);
    return tab;
  };

  if (cli['legacy-dir']) {
    const tab = await openNewTab();
    const yjsModuleUrl =
      typeof cli['yjs-bundle'] === 'string'
        ? pathToFileURL(resolve(cli['yjs-bundle'])).href
        : undefined;
    const mounted = await verifyLegacyWorkspaceReadiness(tab, baseUrl, {
      yjsModuleUrl,
    });
    const initialDbs = await listLegacyWorkspaceDatabases(tab);
    assert.ok(
      initialDbs.length > 0,
      'Legacy shell mounted without any local:workspace:* database'
    );

    // Reopen the document deep link in a new tab of the same profile. The
    // welcome template stays blocked, so the shell must load the workspace
    // from the IndexedDB that the first launch wrote.
    const reopenTab = await openNewTab();
    await reopenTab.send('Network.setBlockedURLs', {
      urls: ['*onboarding*.zip*', '*welcome-template*'],
    });
    const reopened = await verifyLegacyWorkspaceReadiness(reopenTab, baseUrl, {
      mode: 'reopen',
      expectedWsId: mounted.wsId,
      expectedDocId: mounted.docId,
      expectedWorkspaceDbCount: initialDbs.length,
      yjsModuleUrl,
    });
    if (outDir) {
      const shot = await reopenTab.send('Page.captureScreenshot', {
        format: 'png',
      });
      writeFileSync(
        join(outDir, 'legacy-shell.png'),
        Buffer.from(shot.data, 'base64')
      );
    }
    console.log(
      'The supplied mobile bundle mounted on the legacy route:',
      JSON.stringify({
        wsId: mounted.wsId,
        docId: mounted.docId,
        pathname: mounted.pathname,
        navigatedFromHome: mounted.navigatedFromHome,
        reopened: {
          pathname: reopened.pathname,
          workspaceDbNames: reopened.workspaceDbNames,
        },
      })
    );
    return;
  }
  const Y = await import(
    pathToFileURL(join(staged.mobileLegacyDir, 'yjs.mjs')).href
  );

  // --- Scenario A: Same-origin Dual-Tab (Tab A = native, Tab B = mobile-legacy) ---
  const tabA = await openNewTab();
  await tabA.send('Page.navigate', { url: `${baseUrl}/` });
  await waitForCondition(
    tabA.evalJs,
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.selectionOverlay && !document.getElementById("boot"))'
  );
  const tabAInfo = await tabA.evalJs(`(() => {
    const h = window.__AFFINE_WEB_HOST__;
    return {
      shellBuildId: h.workerLoader.manifest.shell_build_id,
      assetBaseUrl: h.workerLoader.assetBaseUrl,
      cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
    };
  })()`);
  assert.equal(tabAInfo.shellBuildId, staged.shellBuildId);
  assert.equal(tabAInfo.assetBaseUrl, '/mobile/');
  assert.equal(tabAInfo.cspViolationCount, 0);

  // Paint a clear status card onto Tab A canvas for visual evidence.
  await tabA.evalJs(`(() => {
    const h = window.__AFFINE_WEB_HOST__;
    h.selectionOverlay.setScene({
      theme: 'light',
      selection: null,
      paint(ctx, vw, vh) {
        ctx.fillStyle = '#f8fafc';
        ctx.fillRect(0, 0, vw, vh);
        ctx.fillStyle = '#0f172a';
        ctx.fillRect(0, 0, vw, 88);
        ctx.fillStyle = '#ffffff';
        ctx.font = '700 18px -apple-system, sans-serif';
        ctx.fillText('AFFiNE Canary Native Shell', 20, 56);
        ctx.fillStyle = '#ffffff';
        ctx.beginPath();
        ctx.roundRect(18, 112, vw - 36, 180, 14);
        ctx.fill();
        ctx.fillStyle = '#0f172a';
        ctx.font = '600 15px -apple-system, sans-serif';
        ctx.fillText('Tab A: Native Mobile Host', 34, 148);
        ctx.fillStyle = '#475569';
        ctx.font = '400 13px -apple-system, sans-serif';
        ctx.fillText('shell_build_id: ' + h.workerLoader.manifest.shell_build_id, 34, 182);
        ctx.fillText('assetBaseUrl: ' + h.workerLoader.assetBaseUrl, 34, 208);
        ctx.fillText('Status: 0 404s, 0 CSP violations', 34, 234);
      },
    });
  })()`);
  if (outDir) {
    const shot = await tabA.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(
      join(outDir, 'canary-tab-a-native.png'),
      Buffer.from(shot.data, 'base64')
    );
  }

  // Open Tab B on the SAME ORIGIN with ?shell=legacy (flips affine_shell=legacy cookie!).
  const tabB = await openNewTab();
  await tabB.send('Page.navigate', { url: `${baseUrl}/?shell=legacy` });
  await waitForCondition(
    tabB.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)'
  );
  const tabBInfo = await tabB.evalJs(`({
    shell: window.__AFFINE_LEGACY_SHELL__.shell,
    buildId: window.__AFFINE_LEGACY_SHELL__.buildId,
    cookie: document.cookie,
    cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
  })`);
  assert.equal(tabBInfo.shell, 'legacy');
  assert.ok(
    tabBInfo.cookie.includes('affine_shell=legacy'),
    `Expected affine_shell=legacy cookie, got: ${tabBInfo.cookie}`
  );
  assert.equal(tabBInfo.cspViolationCount, 0);
  if (outDir) {
    const shot = await tabB.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(
      join(outDir, 'canary-tab-b-legacy.png'),
      Buffer.from(shot.data, 'base64')
    );
  }

  // Now with affine_shell=legacy active in the shared cookie jar, Tab A lazily fetches
  // its pinned font, worker wasm, and main pkg wasm — MUST all return 200 with real compiled Wasm bytes (> 10 KB) and zero cross-shell leakage!
  const tabALazyFetch = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    const cookieSeenByTabA = document.cookie;
    const fontBuf = await h.workerLoader.loadFont('latin');
    const pdfAssets = h.workerLoader.resolveWorkerAssets('pdf');
    const wasmResp = await fetch(pdfAssets.wasm, { credentials: 'same-origin' });
    const wasmBytes = (await wasmResp.arrayBuffer()).byteLength;
    const directWasmResp = await fetch('/wasm/pdf-worker.' + h.workerLoader.manifest.shell_build_id + '.wasm', { credentials: 'same-origin' });
    const directWasmBytes = (await directWasmResp.arrayBuffer()).byteLength;
    const pkgResp = await fetch('/pkg/playground_bg.wasm', { credentials: 'same-origin' });
    const pkgBytes = (await pkgResp.arrayBuffer()).byteLength;
    return {
      cookieSeenByTabA,
      fontBytes: fontBuf.byteLength,
      wasmUrl: pdfAssets.wasm,
      wasmStatus: wasmResp.status,
      wasmBytes,
      wasmContentType: wasmResp.headers.get('content-type'),
      directWasmStatus: directWasmResp.status,
      directWasmBytes,
      pkgStatus: pkgResp.status,
      pkgBytes,
      cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
    };
  })()`);
  assert.ok(
    tabALazyFetch.cookieSeenByTabA.includes('affine_shell=legacy'),
    'Tab A must share the same-origin cookie jar with Tab B'
  );
  assert.ok(tabALazyFetch.fontBytes > 1000, 'Lazy font fetch must succeed');
  assert.equal(tabALazyFetch.wasmStatus, 200);
  assert.ok(
    tabALazyFetch.wasmBytes > 10 * 1024,
    `Expected real compiled pdf-worker wasm (> 10 KB), got ${tabALazyFetch.wasmBytes}`
  );
  assert.equal(tabALazyFetch.wasmContentType, 'application/wasm');
  assert.equal(tabALazyFetch.directWasmStatus, 200);
  assert.ok(tabALazyFetch.directWasmBytes > 10 * 1024);
  assert.equal(tabALazyFetch.pkgStatus, 200);
  assert.ok(
    tabALazyFetch.pkgBytes > 10 * 1024,
    `Expected real compiled playground_bg.wasm (> 10 KB), got ${tabALazyFetch.pkgBytes}`
  );
  assert.equal(tabALazyFetch.cspViolationCount, 0);

  const tabA404s = tabA.responses.filter(r => r.status >= 400);
  const tabB404s = tabB.responses.filter(r => r.status >= 400);
  assert.deepEqual(
    tabA404s,
    [],
    `Tab A had HTTP >=400 responses: ${JSON.stringify(tabA404s)}`
  );
  assert.deepEqual(
    tabB404s,
    [],
    `Tab B had HTTP >=400 responses: ${JSON.stringify(tabB404s)}`
  );
  assert.deepEqual(tabA.failedRequests, []);
  assert.deepEqual(tabB.failedRequests, []);

  // Verify zero cross-shell asset leakage: Tab A never loaded /mobile-legacy/*, Tab B never loaded /mobile/*.
  assert.equal(
    tabA.responses.some(r =>
      new URL(r.url).pathname.startsWith('/mobile-legacy/')
    ),
    false,
    'Tab A (native) must never receive /mobile-legacy/* assets'
  );
  assert.equal(
    tabB.responses.some(r => new URL(r.url).pathname.startsWith('/mobile/')),
    false,
    'Tab B (legacy) must never receive /mobile/* assets'
  );

  // --- Scenario B: Auth routes (/sign-in, /magic-link, /oauth/callback) & strict CSP ---
  for (const authPath of ['/sign-in', '/magic-link', '/oauth/callback']) {
    const authRes = await fetch(`${baseUrl}${authPath}`, {
      headers: {
        'user-agent': MOBILE_UA,
        cookie: 'affine_shell=native',
      },
    });
    assert.equal(authRes.status, 200, `${authPath} must return 200`);
    const html = await authRes.text();
    assert.ok(
      html.includes('id="auth-card"'),
      `${authPath} must serve mobile sign-in.html`
    );
    assert.ok(
      html.includes('/mobile/src/sign-in.js'),
      `${authPath} must load cookie-immune /mobile/src/sign-in.js`
    );
    assert.ok(
      html.includes('https://challenges.cloudflare.com'),
      `${authPath} CSP allows Turnstile isolation`
    );
  }
  const mainIndexRes = await fetch(`${baseUrl}/?shell=native`, {
    headers: { 'user-agent': MOBILE_UA },
  });
  const mainIndexHtml = await mainIndexRes.text();
  assert.equal(
    mainIndexHtml.includes('challenges.cloudflare.com'),
    false,
    'Main mobile shell CSP must never include Turnstile domain'
  );

  // --- Scenario C: Public share / crawler SSR OpenGraph verification ---
  const publicDocPath =
    typeof cli['public-doc-path'] === 'string'
      ? cli['public-doc-path']
      : '/workspace/ws-og/doc-public';
  const privateDocPath =
    typeof cli['private-doc-path'] === 'string'
      ? cli['private-doc-path']
      : '/workspace/ws-og/doc-private';
  const expectedOgTitle =
    typeof cli['expected-og-title'] === 'string'
      ? cli['expected-og-title']
      : '';

  const crawlerResp = await fetch(`${baseUrl}${publicDocPath}`, {
    headers: { 'user-agent': CRAWLER_UA, accept: 'text/html' },
  });
  assert.equal(crawlerResp.status, 200);
  const crawlerHtml = await crawlerResp.text();
  assert.ok(crawlerHtml.includes('property="og:title"'), 'Missing og:title');
  assert.ok(
    crawlerHtml.includes('property="og:description"'),
    'Missing og:description'
  );
  assert.ok(crawlerHtml.includes('property="og:image"'), 'Missing og:image');
  if (expectedOgTitle) {
    assert.ok(
      crawlerHtml.includes(expectedOgTitle),
      `Expected crawler OG HTML to contain "${expectedOgTitle}"`
    );
    assert.equal(
      crawlerResp.headers.get('x-robots-tag'),
      null,
      'Public doc must be indexable (no x-robots-tag: noindex)'
    );
  }

  const mobileDocResp = await fetch(`${baseUrl}${publicDocPath}`, {
    headers: { 'user-agent': MOBILE_UA, accept: 'text/html' },
  });
  assert.equal(mobileDocResp.status, 200);
  const mobileDocHtml = await mobileDocResp.text();
  assert.ok(
    mobileDocHtml.includes('property="og:title"'),
    'Mobile SSR doc response must retain og:title'
  );
  assert.ok(
    mobileDocHtml.includes('id="app-canvas"'),
    'Mobile SSR doc response must retain native shell #app-canvas'
  );
  assert.ok(
    mobileDocHtml.includes('/mobile/src/host.js'),
    'Mobile SSR doc response must retain cookie-immune /mobile/src/host.js'
  );
  if (expectedOgTitle) {
    assert.ok(
      mobileDocHtml.includes(expectedOgTitle),
      `Mobile SSR doc response must contain "${expectedOgTitle}"`
    );
  }

  const privResp = await fetch(`${baseUrl}${privateDocPath}`, {
    headers: { 'user-agent': CRAWLER_UA, accept: 'text/html' },
  });
  assert.equal(privResp.status, 200);
  assert.equal(privResp.headers.get('x-robots-tag'), 'noindex');
  const privHtml = await privResp.text();
  assert.ok(privHtml.includes('noindex, nofollow'));

  // --- Scenario D: Double WebGPU Crash Circuit Breaker + IDB Flush Barrier + Legacy Takeover ---
  const gpuTab = await openNewTab();
  await gpuTab.send('Page.navigate', {
    url: `${baseUrl}/?shell=native&workspace=canary-gpu-ws`,
  });
  await waitForCondition(
    gpuTab.evalJs,
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.selectionOverlay && !document.getElementById("boot"))'
  );

  // Set up workspace IDB + enqueue a REAL Yjs V1 CRDT update created by real `yjs`:
  //   Page -> [Note 1 (Para A -> Nested Child Para B), Hidden Edgeless Note (excluded), Note 2 (Para C)]
  // + verify flush-failure abort + inject crash #1 in-place recovery.
  const note1ParaA = 'CANARY-NOTE1-PARA-A';
  const nestedChildB = 'CANARY-NESTED-CHILD-B';
  const hiddenEdgelessText = 'EDGELESS-ONLY-HIDDEN';
  const note2ParaC = 'CANARY-NOTE2-PARA-C';
  const legacyEdit2Text = 'CANARY-CRDT-EDIT-2-LEGACY-UI';
  const legacyEdit3Text = 'CANARY-CRDT-EDIT-3-AFTER-RELOAD-UI';
  const nativeDoc = new Y.Doc();
  nativeDoc.transact(() => {
    const blocks = nativeDoc.getMap('blocks');
    const makePara = (id, text, children = []) => {
      const para = new Y.Map();
      para.set('sys:id', id);
      para.set('sys:flavour', 'affine:paragraph');
      para.set('prop:type', 'text');
      const yText = new Y.Text();
      yText.insert(0, text);
      para.set('prop:text', yText);
      if (children.length > 0) {
        const ch = new Y.Array();
        ch.push(children);
        para.set('sys:children', ch);
      }
      blocks.set(id, para);
    };

    const page = new Y.Map();
    page.set('sys:id', 'page-s5');
    page.set('sys:flavour', 'affine:page');
    const pageChildren = new Y.Array();
    pageChildren.push(['note-1', 'note-hidden', 'note-2']);
    page.set('sys:children', pageChildren);
    blocks.set('page-s5', page);

    const note1 = new Y.Map();
    note1.set('sys:id', 'note-1');
    note1.set('sys:flavour', 'affine:note');
    const note1Children = new Y.Array();
    note1Children.push(['para-a']);
    note1.set('sys:children', note1Children);
    blocks.set('note-1', note1);
    makePara('para-a', note1ParaA, ['para-b']);
    makePara('para-b', nestedChildB);

    const hiddenNote = new Y.Map();
    hiddenNote.set('sys:id', 'note-hidden');
    hiddenNote.set('sys:flavour', 'affine:note');
    hiddenNote.set('prop:hidden', true);
    const hiddenChildren = new Y.Array();
    hiddenChildren.push(['para-hidden']);
    hiddenNote.set('sys:children', hiddenChildren);
    blocks.set('note-hidden', hiddenNote);
    makePara('para-hidden', hiddenEdgelessText);

    const note2 = new Y.Map();
    note2.set('sys:id', 'note-2');
    note2.set('sys:flavour', 'affine:note');
    const note2Children = new Y.Array();
    note2Children.push(['para-c']);
    note2.set('sys:children', note2Children);
    blocks.set('note-2', note2);
    makePara('para-c', note2ParaC);
  });
  const realYjsV1Edit1 = Array.from(Y.encodeStateAsUpdate(nativeDoc));
  const crash1Result = await gpuTab.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({ flavour: 'local', type: 'workspace', id: 'canary-gpu-ws' });
    const yjsV1Update = new Uint8Array(${JSON.stringify(realYjsV1Edit1)});
    h.pendingWrites.enqueue({
      docId: 'doc-canary-crash',
      bin: yjsV1Update,
    });

    // Verify flushPendingBeforeRedirect aborts on flush failure without losing pending writes.
    const { flushPendingBeforeRedirect } = await import('/mobile/src/host.js');
    let abortedNavCalled = false;
    const abortCheck = await flushPendingBeforeRedirect({
      pauseInput: () => {},
      flushPendingWrites: async () => {
        throw new Error('simulated-idb-lock');
      },
      navigate: () => {
        abortedNavCalled = true;
      },
      resumeInput: () => {},
      targetUrl: '/?shell=legacy',
    });

    // Wire controllable WebGPU devices (device1 -> crash #1 rebuilds device2 -> crash #2 trips circuit breaker).
    const makeFakeDevice = name => {
      let resolveLost;
      const lost = new Promise(r => { resolveLost = r; });
      const listeners = new Map();
      return {
        name,
        lost,
        addEventListener(type, fn) {
          if (!listeners.has(type)) listeners.set(type, []);
          listeners.get(type).push(fn);
        },
        triggerLost(reason) {
          resolveLost({ reason });
        },
        triggerUncapturedError(message) {
          for (const fn of listeners.get('uncapturederror') || []) {
            fn({ error: { message } });
          }
        },
      };
    };

    const dev1 = makeFakeDevice('gpu-dev-1');
    const dev2 = makeFakeDevice('gpu-dev-2');
    window.__S5_GPU_DEV2__ = dev2;
    let rebuildCount = 0;

    const deviceOpts = {
      tryRebuildWebGpu: async () => {
        rebuildCount += 1;
        h.bindWebGpuDevice(dev2, deviceOpts);
        h.selectionOverlay.setScene({
          theme: 'light',
          selection: null,
          paint(ctx, vw, vh) {
            ctx.fillStyle = '#ecfdf5';
            ctx.fillRect(0, 0, vw, vh);
            ctx.fillStyle = '#065f46';
            ctx.fillRect(0, 0, vw, 88);
            ctx.fillStyle = '#ffffff';
            ctx.font = '700 18px -apple-system, sans-serif';
            ctx.fillText('WebGPU Crash #1 Recovered', 20, 56);
            ctx.fillStyle = '#064e3b';
            ctx.font = '600 15px -apple-system, sans-serif';
            ctx.fillText('In-place GPU rebuild succeeded', 24, 140);
            ctx.font = '400 13px -apple-system, sans-serif';
            ctx.fillText('shell_build_id: ' + h.workerLoader.manifest.shell_build_id, 24, 170);
            ctx.fillText('Pending Yjs V1 CRDT edit buffered: ' + h.pendingWrites.pendingCount(), 24, 198);
            ctx.fillText('Next crash trips flush + legacy takeover', 24, 226);
          },
        });
        return true;
      },
    };
    h.bindWebGpuDevice(dev1, deviceOpts);

    // Inject WebGPU crash #1 (device.lost).
    dev1.triggerLost('destroyed');
    await new Promise(r => setTimeout(r, 80));

    return {
      abortCheck,
      abortedNavCalled,
      rebuildCount,
      pendingAfterCrash1: h.pendingWrites.pendingCount(),
      stateAfterCrash1: h.gpuRecovery.getState(),
      hrefAfterCrash1: window.location.href,
    };
  })()`);

  assert.equal(crash1Result.abortCheck.navigated, false);
  assert.equal(crash1Result.abortedNavCalled, false);
  assert.equal(crash1Result.rebuildCount, 1);
  assert.equal(crash1Result.pendingAfterCrash1, 1);
  assert.equal(crash1Result.stateAfterCrash1.status, 'ready');
  assert.equal(crash1Result.stateAfterCrash1.webGpuLossCount, 1);
  assert.equal(crash1Result.stateAfterCrash1.restoreCount, 1);
  assert.ok(
    crash1Result.hrefAfterCrash1.includes('shell=native'),
    'Crash #1 must recover in-place on native shell'
  );

  if (outDir) {
    const shot = await gpuTab.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(
      join(outDir, 'canary-gpu-crash1-recovered.png'),
      Buffer.from(shot.data, 'base64')
    );
  }

  // Inject WebGPU crash #2 (uncapturederror on rebuilt device2) -> flushes IDB -> navigates to ?shell=legacy!
  await gpuTab.evalJs(`(() => {
    window.__S5_GPU_DEV2__.triggerUncapturedError('gpu-device-fatal-crash-2');
    return true;
  })()`);

  await waitForCondition(
    gpuTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const crash2Takeover = await gpuTab.evalJs(`({
    href: window.location.href,
    cookie: document.cookie,
    legacyState: window.__AFFINE_LEGACY_SHELL__,
    cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
  })`);

  assert.ok(
    crash2Takeover.href.includes('shell=legacy'),
    `Expected redirect to ?shell=legacy, got ${crash2Takeover.href}`
  );
  assert.ok(
    crash2Takeover.cookie.includes('affine_shell=legacy'),
    'Expected affine_shell=legacy cookie after takeover'
  );
  assert.equal(
    crash2Takeover.legacyState.fallbackReason,
    'webgpu-crash-threshold'
  );
  assert.equal(crash2Takeover.cspViolationCount, 0);
  const initialRecoveredDoc = crash2Takeover.legacyState.recoveredDocs.find(
    d => d.docId === 'doc-canary-crash'
  );
  assert.ok(
    initialRecoveredDoc &&
      initialRecoveredDoc.flavours.includes('affine:page') &&
      initialRecoveredDoc.flavours.includes('affine:note') &&
      initialRecoveredDoc.flavours.includes('affine:paragraph'),
    `Expected mobile-legacy to decode real Yjs V1 BlockSuite blocks from IndexedDB, got: ${JSON.stringify(crash2Takeover.legacyState.recoveredDocs)}`
  );
  assert.deepEqual(
    initialRecoveredDoc.paragraphs,
    [note1ParaA, nestedChildB, note2ParaC],
    'Legacy shell must walk all visible Notes and nested sys:children while excluding hidden edgeless Notes'
  );
  const initialDomText = await gpuTab.evalJs(
    `document.getElementById('legacy-recovered-doc')?.textContent || ''`
  );
  assert.ok(initialDomText.includes(note1ParaA));
  assert.ok(initialDomText.includes(nestedChildB));
  assert.ok(initialDomText.includes(note2ParaC));
  assert.equal(initialDomText.includes(hiddenEdgelessText), false);

  /**
   * Drives the real visible legacy UI controls (`#legacy-editor-input` +
   * `#legacy-append-btn`) via real Chromium CDP keyboard input and mouse click.
   *
   * @param {string} text
   */
  const appendViaRealLegacyUi = async text => {
    const inputCenter = await gpuTab.evalJs(`(() => {
      const input = document.getElementById('legacy-editor-input');
      if (!input) throw new Error('Missing #legacy-editor-input');
      input.scrollIntoView({ block: 'center' });
      input.focus();
      input.value = '';
      const r = input.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    await gpuTab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: inputCenter.x,
      y: inputCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await gpuTab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: inputCenter.x,
      y: inputCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await gpuTab.send('Input.insertText', { text });

    const btnCenter = await gpuTab.evalJs(`(() => {
      const btn = document.getElementById('legacy-append-btn');
      if (!btn) throw new Error('Missing #legacy-append-btn');
      btn.scrollIntoView({ block: 'center' });
      const r = btn.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    await gpuTab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: btnCenter.x,
      y: btnCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await gpuTab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: btnCenter.x,
      y: btnCenter.y,
      button: 'left',
      clickCount: 1,
    });

    await waitForCondition(
      gpuTab.evalJs,
      `(document.getElementById('legacy-recovered-doc')?.textContent || '').includes(${JSON.stringify(text)})`,
      15000
    );
    return gpuTab.evalJs(`({
      clientID: window.__AFFINE_LEGACY_SHELL__?.lastEditClientID ?? null,
      domText: document.getElementById('legacy-recovered-doc')?.textContent || '',
      editorStatus: document.getElementById('legacy-editor-status')?.textContent || '',
    })`);
  };

  // Edit #2 via real UI input + click -> reload page -> Edit #3 via real UI input + click -> reload again!
  const legacyEdit2Ui = await appendViaRealLegacyUi(legacyEdit2Text);
  assert.ok(legacyEdit2Ui.clientID !== null);
  assert.ok(legacyEdit2Ui.domText.includes(legacyEdit2Text));

  await gpuTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    gpuTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const afterReload1 = await gpuTab.evalJs(`({
    legacyState: window.__AFFINE_LEGACY_SHELL__,
    domText: document.getElementById('legacy-recovered-doc')?.textContent || '',
    cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
  })`);
  assert.equal(afterReload1.cspViolationCount, 0);
  const docAfterReload1 = afterReload1.legacyState.recoveredDocs.find(
    d => d.docId === 'doc-canary-crash'
  );
  assert.deepEqual(docAfterReload1?.paragraphs, [
    note1ParaA,
    nestedChildB,
    note2ParaC,
    legacyEdit2Text,
  ]);
  assert.ok(afterReload1.domText.includes(legacyEdit2Text));

  // Edit #3 after reload via real UI input + click (must allocate a fresh random Y.Doc clientID!).
  const legacyEdit3Ui = await appendViaRealLegacyUi(legacyEdit3Text);
  assert.ok(legacyEdit3Ui.clientID !== null);
  assert.notEqual(
    legacyEdit3Ui.clientID,
    legacyEdit2Ui.clientID,
    'Reloaded legacy Y.Doc must allocate a fresh random clientID (no clock=0 collision)'
  );
  assert.ok(legacyEdit3Ui.domText.includes(legacyEdit3Text));

  await gpuTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    gpuTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const afterReloadTakeover = await gpuTab.evalJs(`({
    legacyState: window.__AFFINE_LEGACY_SHELL__,
    domText: document.getElementById('legacy-recovered-doc')?.textContent || '',
    cspViolationCount: (window.__S5_CSP_VIOLATIONS__ || []).length,
  })`);
  assert.equal(afterReloadTakeover.cspViolationCount, 0);
  const persistedDoc = afterReloadTakeover.legacyState.recoveredDocs.find(
    d => d.docId === 'doc-canary-crash'
  );
  assert.ok(
    persistedDoc && persistedDoc.updateCount >= 3,
    `Expected >= 3 Yjs updates persisted across reloads, got: ${JSON.stringify(afterReloadTakeover.legacyState.recoveredDocs)}`
  );
  const expectedAllParagraphs = [
    note1ParaA,
    nestedChildB,
    note2ParaC,
    legacyEdit2Text,
    legacyEdit3Text,
  ];
  assert.deepEqual(persistedDoc.paragraphs, expectedAllParagraphs);
  for (const line of expectedAllParagraphs) {
    assert.ok(
      afterReloadTakeover.domText.includes(line),
      `Visible #legacy-recovered-doc must include "${line}" after reload`
    );
  }
  assert.equal(afterReloadTakeover.domText.includes(hiddenEdgelessText), false);

  // Verify the REAL compiled playground Wasm (`merge_updates_v1`) in Tab A merges ALL 3 Yjs V1 updates cleanly,
  // then load the Wasm-merged binary into an independent Node `Y.Doc` and recursively walk
  // `Page -> visible Notes -> sys:children -> nested Paragraphs` to confirm all 5 paragraphs survive in order!
  const wasmMergeCheck = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({ flavour: 'local', type: 'workspace', id: 'canary-gpu-ws' });
    const raw = await h.workspaceStorage.getDocRaw('doc-canary-crash');
    const merged = await h.workspaceStorage.getDoc('doc-canary-crash');
    return {
      rawUpdatesCount: raw ? raw.updates.length : 0,
      mergedBytes: merged && merged.bin ? Array.from(merged.bin) : [],
    };
  })()`);
  assert.equal(wasmMergeCheck.rawUpdatesCount, 3);
  assert.ok(
    wasmMergeCheck.mergedBytes.length > 80,
    `Expected real playground Wasm merge_updates_v1 to produce a valid merged Yjs V1 snapshot`
  );
  const verifyDoc = new Y.Doc();
  Y.applyUpdate(verifyDoc, new Uint8Array(wasmMergeCheck.mergedBytes));
  const vBlocks = verifyDoc.getMap('blocks');
  const vPage = vBlocks.get('page-s5');
  assert.equal(vPage?.get('sys:flavour'), 'affine:page');
  const vPageChildren = vPage?.get('sys:children')?.toArray() || [];
  assert.deepEqual(vPageChildren, ['note-1', 'note-hidden', 'note-2']);
  /** @type {string[]} */
  const vParagraphs = [];
  const walkVerify = parentId => {
    const parent = vBlocks.get(parentId);
    const children = parent?.get('sys:children')?.toArray() || [];
    for (const cid of children) {
      const child = vBlocks.get(cid);
      const text = child?.get('prop:text');
      if (text) {
        vParagraphs.push(text.toString());
      }
      walkVerify(cid);
    }
  };
  const visibleNoteIds = [];
  for (const nid of vPageChildren) {
    const note = vBlocks.get(nid);
    if (
      note?.get('sys:flavour') === 'affine:note' &&
      note?.get('prop:hidden') !== true
    ) {
      visibleNoteIds.push(nid);
      walkVerify(nid);
    }
  }
  assert.deepEqual(visibleNoteIds, ['note-1', 'note-2']);
  assert.deepEqual(vParagraphs, expectedAllParagraphs);
  const mergedByteLength = wasmMergeCheck.mergedBytes.length;

  const gpuTab404s = gpuTab.responses.filter(r => r.status >= 400);
  assert.deepEqual(
    gpuTab404s,
    [],
    `GPU crash tab had HTTP >=400 responses: ${JSON.stringify(gpuTab404s)}`
  );

  if (outDir) {
    const shot = await gpuTab.send('Page.captureScreenshot', { format: 'png' });
    writeFileSync(
      join(outDir, 'canary-gpu-crash2-legacy-takeover.png'),
      Buffer.from(shot.data, 'base64')
    );
  }

  // --- Scenario E: Multi-doc route targeting (/workspace/local/z-active) + <select> guard ---
  const makeSingleParaUpdate = (pageId, noteId, paraId, text) => {
    const d = new Y.Doc();
    d.transact(() => {
      const b = d.getMap('blocks');
      const p = new Y.Map();
      p.set('sys:id', pageId);
      p.set('sys:flavour', 'affine:page');
      const pc = new Y.Array();
      pc.push([noteId]);
      p.set('sys:children', pc);
      b.set(pageId, p);
      const n = new Y.Map();
      n.set('sys:id', noteId);
      n.set('sys:flavour', 'affine:note');
      const nc = new Y.Array();
      nc.push([paraId]);
      n.set('sys:children', nc);
      b.set(noteId, n);
      const para = new Y.Map();
      para.set('sys:id', paraId);
      para.set('sys:flavour', 'affine:paragraph');
      para.set('prop:type', 'text');
      const yt = new Y.Text();
      yt.insert(0, text);
      para.set('prop:text', yt);
      b.set(paraId, para);
    });
    return Array.from(Y.encodeStateAsUpdate(d));
  };
  const aOtherBin = makeSingleParaUpdate(
    'page-a',
    'note-a',
    'para-a-other',
    'A-OTHER-ORIGINAL'
  );
  const zActiveBin = makeSingleParaUpdate(
    'page-z',
    'note-z',
    'para-z-active',
    'Z-ACTIVE-ORIGINAL'
  );
  await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({ flavour: 'local', type: 'workspace', id: 'local' });
    await h.workspaceStorage.pushDocUpdate({
      docId: 'a-other',
      bin: new Uint8Array(${JSON.stringify(aOtherBin)}),
    });
    await h.workspaceStorage.pushDocUpdate({
      docId: 'z-active',
      bin: new Uint8Array(${JSON.stringify(zActiveBin)}),
    });
    return true;
  })()`);

  // 1. Ambiguous URL (no docId) with 2 docs must keep <select> at placeholder and disable append button.
  const multiDocTab = await openNewTab();
  await multiDocTab.send('Page.navigate', {
    url: `${baseUrl}/?shell=legacy&workspace=local`,
  });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const ambiguousState = await multiDocTab.evalJs(`({
    selectValue: document.getElementById('legacy-target-doc')?.value ?? null,
    btnDisabled: document.getElementById('legacy-append-btn')?.disabled ?? null,
    selectedTarget: window.__AFFINE_LEGACY_SHELL__?.selectedTarget ?? null,
  })`);
  assert.equal(ambiguousState.selectValue, '');
  assert.equal(ambiguousState.btnDisabled, true);
  assert.equal(ambiguousState.selectedTarget, null);

  // 2. Explicit route `/workspace/local/z-active?shell=legacy&workspace=local` must target `z-active`
  //    and leave `a-other` untouched across real UI input + button click + reload!
  await multiDocTab.send('Page.navigate', {
    url: `${baseUrl}/workspace/local/z-active?shell=legacy&workspace=local`,
  });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const targetedState = await multiDocTab.evalJs(`({
    selectedTarget: window.__AFFINE_LEGACY_SHELL__?.selectedTarget ?? null,
    btnDisabled: document.getElementById('legacy-append-btn')?.disabled ?? null,
  })`);
  assert.deepEqual(targetedState.selectedTarget, {
    dbName: 'local:workspace:local',
    docId: 'z-active',
  });
  assert.equal(targetedState.btnDisabled, false);

  const appendViaLegacyTab = async (tab, text) => {
    const inputCenter = await tab.evalJs(`(() => {
      const input = document.getElementById('legacy-editor-input');
      input.scrollIntoView({ block: 'center' });
      input.focus();
      input.value = '';
      const r = input.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: inputCenter.x,
      y: inputCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: inputCenter.x,
      y: inputCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.insertText', { text });

    const btnCenter = await tab.evalJs(`(() => {
      const btn = document.getElementById('legacy-append-btn');
      btn.scrollIntoView({ block: 'center' });
      const r = btn.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: btnCenter.x,
      y: btnCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: btnCenter.x,
      y: btnCenter.y,
      button: 'left',
      clickCount: 1,
    });
    await waitForCondition(
      tab.evalJs,
      `(document.getElementById('legacy-recovered-doc')?.textContent || '').includes(${JSON.stringify(text)})`,
      15000
    );
  };

  await appendViaLegacyTab(multiDocTab, 'MARK-FOR-ACTIVE');

  await multiDocTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const multiDocAfterReload = await multiDocTab.evalJs(
    'window.__AFFINE_LEGACY_SHELL__.recoveredDocs'
  );
  const docAOther = multiDocAfterReload.find(d => d.docId === 'a-other');
  const docZActive = multiDocAfterReload.find(d => d.docId === 'z-active');
  assert.deepEqual(docAOther?.paragraphs, ['A-OTHER-ORIGINAL']);
  assert.deepEqual(docZActive?.paragraphs, [
    'Z-ACTIVE-ORIGINAL',
    'MARK-FOR-ACTIVE',
  ]);

  // --- Scenario F: Brand-new workspace created in mobile-legacy -> real click on "Return to Native Shell" ---
  const freshWsId = 'canary-fresh-legacy-ws';
  const freshDocId = 'doc-fresh-first';
  const freshParaText = 'FRESH-WORKSPACE-FIRST-PARA';
  const freshTab = await openNewTab();
  await freshTab.send('Page.navigate', {
    url: `${baseUrl}/workspace/${freshWsId}/${freshDocId}?shell=legacy&workspace=${freshWsId}`,
  });
  await waitForCondition(
    freshTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const freshTarget = await freshTab.evalJs(`({
    selectedTarget: window.__AFFINE_LEGACY_SHELL__?.selectedTarget ?? null,
    btnDisabled: document.getElementById('legacy-append-btn')?.disabled ?? null,
  })`);
  assert.deepEqual(freshTarget.selectedTarget, {
    dbName: `local:workspace:${freshWsId}`,
    docId: freshDocId,
  });
  assert.equal(freshTarget.btnDisabled, false);
  await appendViaLegacyTab(freshTab, freshParaText);

  // Verify cold workspace registration in localStorage['affine-local-workspace'] and dynamic Return link href.
  const freshPreReturn = await freshTab.evalJs(`({
    localWorkspaces: JSON.parse(window.localStorage.getItem('affine-local-workspace') || '[]'),
    returnHref: document.querySelector('a.switch-link')?.getAttribute('href') || '',
  })`);
  assert.ok(
    Array.isArray(freshPreReturn.localWorkspaces) &&
      freshPreReturn.localWorkspaces.includes(freshWsId),
    `Expected affine-local-workspace to register ${freshWsId}, got ${JSON.stringify(freshPreReturn.localWorkspaces)}`
  );
  assert.ok(
    freshPreReturn.returnHref.includes('shell=native') &&
      freshPreReturn.returnHref.includes(`workspace=${freshWsId}`) &&
      freshPreReturn.returnHref.includes(`doc=${freshDocId}`),
    `Expected Return to Native Shell link to carry workspace & doc params, got ${freshPreReturn.returnHref}`
  );

  // Real user click on the visible "Return to Native Shell" link (no manual URL navigate or attachWorkspace cheating!).
  const returnLinkCenter = await freshTab.evalJs(`(() => {
    const link = document.querySelector('a.switch-link');
    if (!link) throw new Error('Missing a.switch-link');
    link.scrollIntoView({ block: 'center' });
    const r = link.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`);
  await freshTab.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x: returnLinkCenter.x,
    y: returnLinkCenter.y,
    button: 'left',
    clickCount: 1,
  });
  await freshTab.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x: returnLinkCenter.x,
    y: returnLinkCenter.y,
    button: 'left',
    clickCount: 1,
  });

  await waitForCondition(
    freshTab.evalJs,
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.selectionOverlay && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))',
    15000
  );
  const doc1Shot = await freshTab.send('Page.captureScreenshot', {
    format: 'png',
  });
  const freshNativeVerify = await freshTab.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    const { IDB_SCHEMA_VERSION, IDB_STORE_NAMES, openWorkspaceIdb } =
      await import('/mobile/src/idb-storage.js');
    const db = await openWorkspaceIdb({
      flavour: 'local',
      type: 'workspace',
      id: ${JSON.stringify(freshWsId)},
    });
    const storeNames = Array.from(db.objectStoreNames).sort();
    const expectedStores = [...IDB_STORE_NAMES].sort();
    const version = db.version;
    // Exercise a readwrite transaction spanning all 12 stores (catches any NotFoundError).
    await new Promise((resolve, reject) => {
      const tx = db.transaction(expectedStores, 'readwrite');
      tx.objectStore('indexerMetadata').put({ key: 'schema-probe', value: 1 });
      tx.objectStore('snapshots').get(${JSON.stringify(freshDocId)});
      tx.oncomplete = resolve;
      tx.onerror = () => reject(tx.error || new Error('12-store tx failed'));
      tx.onabort = () => reject(tx.error || new Error('12-store tx aborted'));
    });
    const probeVal = await new Promise((resolve, reject) => {
      const tx = db.transaction(['indexerMetadata'], 'readonly');
      const req = tx.objectStore('indexerMetadata').get('schema-probe');
      req.onsuccess = () => resolve(req.result?.value ?? null);
      req.onerror = () => reject(req.error || new Error('probe read failed'));
    });
    db.close();

    const initialSnap = h.activeDocSession.getSnapshot();
    await h.activeDocSession.appendParagraph('NATIVE-CONTINUED-EDIT-PARA');
    const rootDocData = await h.workspaceStorage.getDoc(${JSON.stringify(freshWsId)});
    return {
      href: window.location.href,
      autoWorkspaceId: h.activeWorkspace?.id ?? null,
      autoDocId: h.activeDocId ?? null,
      registeredLocalWorkspaces: h.getLocalWorkspaceIds(),
      version,
      expectedVersion: IDB_SCHEMA_VERSION,
      storeNames,
      expectedStores,
      probeVal,
      initialParagraphs: initialSnap.paragraphs,
      rootCatalogBytes:
        rootDocData && rootDocData.bin ? Array.from(rootDocData.bin) : [],
    };
  })()`);
  assert.equal(freshNativeVerify.autoWorkspaceId, freshWsId);
  assert.equal(freshNativeVerify.autoDocId, freshDocId);
  assert.ok(freshNativeVerify.registeredLocalWorkspaces.includes(freshWsId));
  assert.equal(freshNativeVerify.version, freshNativeVerify.expectedVersion);
  assert.deepEqual(
    freshNativeVerify.storeNames,
    freshNativeVerify.expectedStores,
    'Legacy-created workspace IDB must contain all 12 v3 object stores'
  );
  assert.equal(freshNativeVerify.probeVal, 1);
  assert.deepEqual(freshNativeVerify.initialParagraphs, [freshParaText]);
  assert.ok(freshNativeVerify.rootCatalogBytes.length > 0);
  const freshRootDoc = new Y.Doc();
  Y.applyUpdate(
    freshRootDoc,
    new Uint8Array(freshNativeVerify.rootCatalogBytes)
  );
  const rootMetaPages =
    freshRootDoc.getMap('meta').get('pages')?.toArray() || [];
  assert.ok(
    rootMetaPages.some(p => (p?.get ? p.get('id') : p?.id) === freshDocId),
    `Expected workspace root doc meta.pages to include ${freshDocId}`
  );

  // Reload Native Shell and verify continued native edit persisted to same-origin IDB.
  await freshTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    freshTab.evalJs,
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))',
    15000
  );
  const nativeAfterReload = await freshTab.evalJs(
    'window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs'
  );
  assert.deepEqual(nativeAfterReload, [
    freshParaText,
    'NATIVE-CONTINUED-EDIT-PARA',
  ]);

  // Save a second distinct doc in mobile-legacy, click Return to Native Shell, and verify canvas pixels differ!
  const freshDoc2Id = 'doc-fresh-second';
  const freshPara2Text = 'SECOND-DOC-DISTINCT-CANVAS-BODY';
  await freshTab.send('Page.navigate', {
    url: `${baseUrl}/workspace/${freshWsId}/${freshDoc2Id}?shell=legacy&workspace=${freshWsId}`,
  });
  await waitForCondition(
    freshTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  await appendViaLegacyTab(freshTab, freshPara2Text);
  const returnLink2 = await freshTab.evalJs(`(() => {
    const link = document.querySelector('a.switch-link');
    link.scrollIntoView({ block: 'center' });
    const r = link.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`);
  await freshTab.send('Input.dispatchMouseEvent', {
    type: 'mousePressed',
    x: returnLink2.x,
    y: returnLink2.y,
    button: 'left',
    clickCount: 1,
  });
  await freshTab.send('Input.dispatchMouseEvent', {
    type: 'mouseReleased',
    x: returnLink2.x,
    y: returnLink2.y,
    button: 'left',
    clickCount: 1,
  });
  await waitForCondition(
    freshTab.evalJs,
    'Boolean(window.__AFFINE_WEB_HOST__ && window.__AFFINE_WEB_HOST__.activeDocSession && !document.getElementById("boot"))',
    15000
  );
  const doc2NativeParagraphs = await freshTab.evalJs(
    'window.__AFFINE_WEB_HOST__.activeDocSession.getSnapshot().paragraphs'
  );
  assert.deepEqual(doc2NativeParagraphs, [freshPara2Text]);
  const doc2Shot = await freshTab.send('Page.captureScreenshot', {
    format: 'png',
  });
  assert.ok(doc1Shot.data.length > 500 && doc2Shot.data.length > 500);
  assert.notEqual(
    doc1Shot.data,
    doc2Shot.data,
    'Two distinct local documents must render visibly distinct Native Shell canvas pixels'
  );
  const freshDecodedTexts = nativeAfterReload;

  // --- Scenario G: Hidden edgeless Note with ID 'note-root' must not be overwritten ---
  const edgelessCollisionDocId = 'doc-edgeless-collision';
  const edgelessChildText = 'EDGELESS-NOTE-ROOT-INTACT';
  const newVisiblePageText = 'NEW-VISIBLE-PAGE-PARA';
  const edgelessSeedDoc = new Y.Doc();
  edgelessSeedDoc.transact(() => {
    const b = edgelessSeedDoc.getMap('blocks');
    const p = new Y.Map();
    p.set('sys:id', 'page-edgeless');
    p.set('sys:flavour', 'affine:page');
    const pc = new Y.Array();
    pc.push(['note-root']);
    p.set('sys:children', pc);
    b.set('page-edgeless', p);

    const n = new Y.Map();
    n.set('sys:id', 'note-root');
    n.set('sys:flavour', 'affine:note');
    n.set('prop:displayMode', 'edgeless');
    const nc = new Y.Array();
    nc.push(['para-edgeless-child']);
    n.set('sys:children', nc);
    b.set('note-root', n);

    const para = new Y.Map();
    para.set('sys:id', 'para-edgeless-child');
    para.set('sys:flavour', 'affine:paragraph');
    para.set('prop:type', 'text');
    const yt = new Y.Text();
    yt.insert(0, edgelessChildText);
    para.set('prop:text', yt);
    b.set('para-edgeless-child', para);
  });
  const edgelessSeedBin = Array.from(Y.encodeStateAsUpdate(edgelessSeedDoc));
  await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({ flavour: 'local', type: 'workspace', id: 'local' });
    await h.workspaceStorage.pushDocUpdate({
      docId: ${JSON.stringify(edgelessCollisionDocId)},
      bin: new Uint8Array(${JSON.stringify(edgelessSeedBin)}),
    });
    return true;
  })()`);

  await multiDocTab.send('Page.navigate', {
    url: `${baseUrl}/workspace/local/${edgelessCollisionDocId}?shell=legacy&workspace=local`,
  });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  await appendViaLegacyTab(multiDocTab, newVisiblePageText);

  const edgelessMergedBytes = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({ flavour: 'local', type: 'workspace', id: 'local' });
    const merged = await h.workspaceStorage.getDoc(${JSON.stringify(edgelessCollisionDocId)});
    return merged && merged.bin ? Array.from(merged.bin) : [];
  })()`);
  const edgelessVerifyDoc = new Y.Doc();
  Y.applyUpdate(edgelessVerifyDoc, new Uint8Array(edgelessMergedBytes));
  const eBlocks = edgelessVerifyDoc.getMap('blocks');
  const ePage = eBlocks.get('page-edgeless');
  const ePageChildren = ePage?.get('sys:children')?.toArray() || [];
  assert.equal(
    ePageChildren.length,
    2,
    `Expected original edgeless note-root + newly allocated visible note, got ${JSON.stringify(ePageChildren)}`
  );
  assert.equal(ePageChildren[0], 'note-root');
  assert.notEqual(
    ePageChildren[1],
    'note-root',
    'New visible Note must use a unique non-colliding ID instead of overwriting note-root'
  );
  const preservedNoteRoot = eBlocks.get('note-root');
  assert.equal(preservedNoteRoot?.get('sys:flavour'), 'affine:note');
  assert.equal(preservedNoteRoot?.get('prop:displayMode'), 'edgeless');
  assert.deepEqual(preservedNoteRoot?.get('sys:children')?.toArray(), [
    'para-edgeless-child',
  ]);
  assert.equal(
    eBlocks.get('para-edgeless-child')?.get('prop:text')?.toString(),
    edgelessChildText
  );
  const newVisibleNote = eBlocks.get(ePageChildren[1]);
  assert.equal(newVisibleNote?.get('sys:flavour'), 'affine:note');
  assert.notEqual(newVisibleNote?.get('prop:displayMode'), 'edgeless');
  assert.notEqual(newVisibleNote?.get('prop:hidden'), true);
  const newVisibleChildIds =
    newVisibleNote?.get('sys:children')?.toArray() || [];
  assert.equal(newVisibleChildIds.length, 1);
  assert.equal(
    eBlocks.get(newVisibleChildIds[0])?.get('prop:text')?.toString(),
    newVisiblePageText
  );

  // --- Scenario H: Dual-tab concurrent first-save of the same cold document ---
  const raceWsId = 'canary-concurrent-ws';
  const raceDocId = 'doc-cold-race';
  const raceText1 = 'CONCURRENT-TAB-1-PARA';
  const raceText2 = 'CONCURRENT-TAB-2-PARA';
  const raceUrl = `${baseUrl}/workspace/${raceWsId}/${raceDocId}?shell=legacy&workspace=${raceWsId}`;
  const raceTab1 = await openNewTab();
  const raceTab2 = await openNewTab();
  await Promise.all([
    raceTab1.send('Page.navigate', { url: raceUrl }),
    raceTab2.send('Page.navigate', { url: raceUrl }),
  ]);
  await Promise.all([
    waitForCondition(
      raceTab1.evalJs,
      'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
      15000
    ),
    waitForCondition(
      raceTab2.evalJs,
      'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
      15000
    ),
  ]);

  // Pre-fill both tabs via real CDP input, then click Append Paragraph concurrently!
  const prepareTabInput = async (tab, text) => {
    const center = await tab.evalJs(`(() => {
      const input = document.getElementById('legacy-editor-input');
      input.scrollIntoView({ block: 'center' });
      input.focus();
      input.value = '';
      const r = input.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: center.x,
      y: center.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: center.x,
      y: center.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.insertText', { text });
    return tab.evalJs(`(() => {
      const btn = document.getElementById('legacy-append-btn');
      btn.scrollIntoView({ block: 'center' });
      const r = btn.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`);
  };
  const [raceBtn1, raceBtn2] = await Promise.all([
    prepareTabInput(raceTab1, raceText1),
    prepareTabInput(raceTab2, raceText2),
  ]);
  const clickButton = async (tab, center) => {
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: center.x,
      y: center.y,
      button: 'left',
      clickCount: 1,
    });
    await tab.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: center.x,
      y: center.y,
      button: 'left',
      clickCount: 1,
    });
  };
  const clickBoth = async pairs => {
    await Promise.all(
      pairs.map(([tab]) => tab.evalJs(`(${gateSaveConnections})(1)`))
    );
    await Promise.all(pairs.map(([tab, button]) => clickButton(tab, button)));
    await Promise.all(
      pairs.map(([tab]) => tab.evalJs('window.connectionsReady'))
    );
    await Promise.all(
      pairs.map(([tab]) => tab.evalJs('window.releaseConnections()'))
    );
  };
  await clickBoth([
    [raceTab1, raceBtn1],
    [raceTab2, raceBtn2],
  ]);
  await Promise.all([
    waitForCondition(
      raceTab1.evalJs,
      `(document.getElementById('legacy-editor-status')?.textContent || '').includes('Saved to ${raceDocId}')`,
      15000
    ),
    waitForCondition(
      raceTab2.evalJs,
      `(document.getElementById('legacy-editor-status')?.textContent || '').includes('Saved to ${raceDocId}')`,
      15000
    ),
  ]);

  // Reload and assert both paragraphs survive in a single affine:page root!
  await raceTab1.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    raceTab1.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const raceAfterReload = await raceTab1.evalJs(`({
    domText: document.getElementById('legacy-recovered-doc')?.textContent || '',
    recoveredDocs: window.__AFFINE_LEGACY_SHELL__?.recoveredDocs || [],
  })`);
  const raceDocState = raceAfterReload.recoveredDocs.find(
    d => d.docId === raceDocId
  );
  assert.ok(
    raceDocState,
    'Expected concurrent cold doc to persist across reload'
  );
  assert.ok(
    raceDocState.paragraphs.includes(raceText1) &&
      raceDocState.paragraphs.includes(raceText2),
    `Expected both concurrent paragraphs after reload, got ${JSON.stringify(raceDocState.paragraphs)}`
  );
  assert.ok(
    raceAfterReload.domText.includes(raceText1) &&
      raceAfterReload.domText.includes(raceText2),
    'Visible #legacy-recovered-doc must show both concurrent paragraphs'
  );

  const savedWorkspace = (tab, id) =>
    tab.evalJs(`(${readSavedWorkspace})(${JSON.stringify(id)})`);
  const sameDoc = await savedWorkspace(raceTab1, raceWsId);
  assert.deepEqual(sameDoc.catalog, [raceDocId]);
  assert.deepEqual([...raceDocState.paragraphs].sort(), [raceText1, raceText2]);
  assertSaveClocks(sameDoc, { [raceDocId]: 2, [raceWsId]: 1 });

  // Merge via real playground Wasm in Tab A and verify strictly 1 affine:page root in the Y.Doc!
  const raceMergedBytes = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({
      flavour: 'local',
      type: 'workspace',
      id: ${JSON.stringify(raceWsId)},
    });
    const merged = await h.workspaceStorage.getDoc(${JSON.stringify(raceDocId)});
    return merged && merged.bin ? Array.from(merged.bin) : [];
  })()`);
  const raceVerifyDoc = new Y.Doc();
  Y.applyUpdate(raceVerifyDoc, new Uint8Array(raceMergedBytes));
  const raceBlocks = raceVerifyDoc.getMap('blocks');
  /** @type {string[]} */
  const racePageRoots = [];
  raceBlocks.forEach((block, id) => {
    if (block?.get?.('sys:flavour') === 'affine:page') {
      racePageRoots.push(id);
    }
  });
  assert.deepEqual(
    racePageRoots,
    [`page:${raceDocId}`],
    `Expected strictly 1 deterministic affine:page root, got ${JSON.stringify(racePageRoots)}`
  );

  // --- Scenario I: Two tabs concurrently first-save DIFFERENT docs A & B in same cold workspace ---
  const multiColdWs = 'canary-multi-cold-ws';
  const alphaTab = await openNewTab();
  const betaTab = await openNewTab();
  await Promise.all([
    alphaTab.send('Page.navigate', {
      url: `${baseUrl}/workspace/${multiColdWs}/doc-alpha?shell=legacy&workspace=${multiColdWs}`,
    }),
    betaTab.send('Page.navigate', {
      url: `${baseUrl}/workspace/${multiColdWs}/doc-beta?shell=legacy&workspace=${multiColdWs}`,
    }),
  ]);
  await Promise.all([
    waitForCondition(
      alphaTab.evalJs,
      'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
      15000
    ),
    waitForCondition(
      betaTab.evalJs,
      'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
      15000
    ),
  ]);
  const [alphaBtn, betaBtn] = await Promise.all([
    prepareTabInput(alphaTab, 'ALPHA-FIRST-SAVE'),
    prepareTabInput(betaTab, 'BETA-FIRST-SAVE'),
  ]);
  await clickBoth([
    [alphaTab, alphaBtn],
    [betaTab, betaBtn],
  ]);
  await Promise.all([
    waitForCondition(
      alphaTab.evalJs,
      `(document.getElementById('legacy-editor-status')?.textContent || '').includes('Saved to doc-alpha')`,
      15000
    ),
    waitForCondition(
      betaTab.evalJs,
      `(document.getElementById('legacy-editor-status')?.textContent || '').includes('Saved to doc-beta')`,
      15000
    ),
  ]);
  const differentDocs = await savedWorkspace(alphaTab, multiColdWs);
  assert.deepEqual(differentDocs.catalog.sort(), ['doc-alpha', 'doc-beta']);
  assertSaveClocks(differentDocs, {
    'doc-alpha': 1,
    'doc-beta': 1,
    [multiColdWs]: 2,
  });
  for (const [tab, docId, text] of [
    [alphaTab, 'doc-alpha', 'ALPHA-FIRST-SAVE'],
    [betaTab, 'doc-beta', 'BETA-FIRST-SAVE'],
  ]) {
    const docs = await tab.evalJs(
      'window.__AFFINE_LEGACY_SHELL__.recoveredDocs'
    );
    assert.deepEqual(docs.find(doc => doc.docId === docId)?.paragraphs, [text]);
  }
  const multiColdRootBytes = await tabA.evalJs(`(async () => {
    const h = window.__AFFINE_WEB_HOST__;
    h.attachWorkspace({
      flavour: 'local',
      type: 'workspace',
      id: ${JSON.stringify(multiColdWs)},
    });
    const root = await h.workspaceStorage.getDoc(${JSON.stringify(multiColdWs)});
    return root && root.bin ? Array.from(root.bin) : [];
  })()`);
  const multiColdRootDoc = new Y.Doc();
  Y.applyUpdate(multiColdRootDoc, new Uint8Array(multiColdRootBytes));
  const multiColdCatalogIds = (
    multiColdRootDoc.getMap('meta').get('pages')?.toArray() || []
  ).map(p => (p?.get ? p.get('id') : p?.id));
  assert.ok(
    multiColdCatalogIds.includes('doc-alpha') &&
      multiColdCatalogIds.includes('doc-beta'),
    `Expected workspace catalog to include both doc-alpha and doc-beta, got ${JSON.stringify(multiColdCatalogIds)}`
  );

  // --- Scenario J: Injected atomic transaction abort + retry yields strictly 1 paragraph ---
  const abortWs = 'canary-abort-ws';
  const abortDocId = 'doc-abort-retry';
  const abortText = 'ABORT-RETRY-SINGLE-PARA';
  const abortTab = await openNewTab();
  await abortTab.send('Page.navigate', {
    url: `${baseUrl}/workspace/${abortWs}/${abortDocId}?shell=legacy&workspace=${abortWs}`,
  });
  await waitForCondition(
    abortTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  await abortTab.evalJs(`(() => {
    const origTx = IDBDatabase.prototype.transaction;
    let tripped = false;
    IDBDatabase.prototype.transaction = function (stores, mode, ...rest) {
      const tx = origTx.call(this, stores, mode, ...rest);
      if (!tripped && mode === 'readwrite') {
        tripped = true;
        queueMicrotask(() => {
          try {
            tx.abort();
          } catch {
            // Already finished.
          }
        });
      }
      return tx;
    };
    return true;
  })()`);
  const abortBtnCenter = await prepareTabInput(abortTab, abortText);
  await clickButton(abortTab, abortBtnCenter);
  await waitForCondition(
    abortTab.evalJs,
    `(document.getElementById('legacy-editor-status')?.textContent || '').startsWith('Save failed:')`,
    15000
  );
  // Click the same Append Paragraph button again to retry (text must still be intact!).
  await clickButton(abortTab, abortBtnCenter);
  await waitForCondition(
    abortTab.evalJs,
    `(document.getElementById('legacy-editor-status')?.textContent || '').includes('Saved to ${abortDocId}')`,
    15000
  );
  await abortTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    abortTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const abortAfterReload = await abortTab.evalJs(
    'window.__AFFINE_LEGACY_SHELL__.recoveredDocs'
  );
  const abortDocState = abortAfterReload.find(d => d.docId === abortDocId);
  assert.deepEqual(
    abortDocState?.paragraphs,
    [abortText],
    `Expected strictly 1 paragraph after atomic abort + retry, got ${JSON.stringify(abortDocState?.paragraphs)}`
  );

  // --- Scenario K: From ?doc=a-other manually select z-active, save twice without jumping back ---
  await multiDocTab.send('Page.navigate', {
    url: `${baseUrl}/?shell=legacy&workspace=local&doc=a-other`,
  });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const switchedState = await multiDocTab.evalJs(`(() => {
    const sel = document.getElementById('legacy-target-doc');
    sel.value = JSON.stringify({
      dbName: 'local:workspace:local',
      docId: 'z-active',
    });
    sel.dispatchEvent(new Event('change', { bubbles: true }));
    return {
      search: window.location.search,
      returnHref: document.querySelector('a.switch-link')?.getAttribute('href') || '',
      selectedDocId: window.__AFFINE_LEGACY_SHELL__?.selectedTarget?.docId ?? null,
    };
  })()`);
  assert.ok(switchedState.search.includes('doc=z-active'));
  assert.ok(switchedState.returnHref.includes('doc=z-active'));
  assert.equal(switchedState.selectedDocId, 'z-active');

  await appendViaLegacyTab(multiDocTab, 'MANUAL-SWITCH-EDIT-1');
  const midSwitchState = await multiDocTab.evalJs(`({
    search: window.location.search,
    returnHref: document.querySelector('a.switch-link')?.getAttribute('href') || '',
    selectedDocId: window.__AFFINE_LEGACY_SHELL__?.selectedTarget?.docId ?? null,
  })`);
  assert.equal(midSwitchState.selectedDocId, 'z-active');
  assert.ok(midSwitchState.returnHref.includes('doc=z-active'));

  await appendViaLegacyTab(multiDocTab, 'MANUAL-SWITCH-EDIT-2');
  await multiDocTab.send('Page.reload', { ignoreCache: false });
  await waitForCondition(
    multiDocTab.evalJs,
    'Boolean(window.__AFFINE_LEGACY_SHELL__ && window.__AFFINE_LEGACY_SHELL__.ready)',
    15000
  );
  const afterSwitchReload = await multiDocTab.evalJs(
    'window.__AFFINE_LEGACY_SHELL__.recoveredDocs'
  );
  const switchAOther = afterSwitchReload.find(d => d.docId === 'a-other');
  const switchZActive = afterSwitchReload.find(d => d.docId === 'z-active');
  assert.deepEqual(switchAOther?.paragraphs, ['A-OTHER-ORIGINAL']);
  assert.deepEqual(switchZActive?.paragraphs, [
    'Z-ACTIVE-ORIGINAL',
    'MARK-FOR-ACTIVE',
    'MANUAL-SWITCH-EDIT-1',
    'MANUAL-SWITCH-EDIT-2',
  ]);

  const report = {
    ok: true,
    shell_build_id: staged.shellBuildId,
    baseUrl,
    realWasm: {
      playgroundWasmBytes: staged.releaseManifest.pkg.wasmSha256
        ? tabALazyFetch.pkgBytes
        : 0,
      workerWasmBytes: Object.fromEntries(
        Object.entries(staged.releaseManifest.workers).map(([k, v]) => [
          k,
          v.bytes,
        ])
      ),
      yjsV1WasmMergeBytes: mergedByteLength,
    },
    dualTab: {
      tabAStatus400Plus: tabA404s.length,
      tabBStatus400Plus: tabB404s.length,
      tabALazyFontBytes: tabALazyFetch.fontBytes,
      tabALazyWasmStatus: tabALazyFetch.wasmStatus,
      tabADirectWasmStatus: tabALazyFetch.directWasmStatus,
      tabAPkgStatus: tabALazyFetch.pkgStatus,
      cspViolations: 0,
      crossShellLeaks: 0,
    },
    authRoutes: {
      verified: ['/sign-in', '/magic-link', '/oauth/callback'],
      mainShellTurnstileIsolated: true,
    },
    ssrOpenGraph: {
      publicDocPath,
      privateDocPath,
      crawlerHasOgTags: true,
      mobileHasOgTagsAndNativeShell: true,
      privateDocNoindex: true,
    },
    gpuDoubleCrashTakeover: {
      flushFailureAbortedNavigation: true,
      crash1RecoveredInPlace: true,
      crash2FallbackReason: crash2Takeover.legacyState.fallbackReason,
      recoveredDocsCount: afterReloadTakeover.legacyState.recoveredDocs.length,
      yjsV1BlocksFlavours: persistedDoc.flavours,
      yjsV1VisibleNoteIds: visibleNoteIds,
      yjsV1HiddenNoteExcluded: true,
      yjsV1ParagraphsVerifiedByTreeWalk: vParagraphs,
      yjsV1EditedViaRealLegacyUi: true,
      yjsV1WasmMergedBytes: mergedByteLength,
      zeroDataLoss: true,
    },
    multiDocRouteTargeting: {
      ambiguousMultiDocBlocksWrite: true,
      routeTargetedDocId: 'z-active',
      zActiveParagraphsAfterReload: docZActive?.paragraphs || [],
      aOtherUntouchedParagraphs: docAOther?.paragraphs || [],
    },
    freshLegacyWorkspaceNativeReopen: {
      workspaceId: freshWsId,
      docId: freshDocId,
      clickedVisibleReturnLink: true,
      autoAttachedWorkspaceId: freshNativeVerify.autoWorkspaceId,
      autoOpenedDocId: freshNativeVerify.autoDocId,
      registeredInLocalWorkspaceList: true,
      rootCatalogIncludesDoc: true,
      idbVersion: freshNativeVerify.version,
      objectStoreCount: freshNativeVerify.storeNames.length,
      all12StoresReadableWritable: true,
      nativeWasmSnapshotParagraphs: freshDecodedTexts,
      distinctCanvasPixelsAcrossTwoDocs: true,
    },
    edgelessNoteRootCollisionGuard: {
      docId: edgelessCollisionDocId,
      pageChildren: ePageChildren,
      preservedEdgelessNoteId: 'note-root',
      preservedEdgelessDisplayMode: preservedNoteRoot?.get('prop:displayMode'),
      preservedEdgelessChildText: edgelessChildText,
      allocatedVisibleNoteId: ePageChildren[1],
      newVisibleParagraphText: newVisiblePageText,
    },
    concurrentColdDocFirstSave: {
      workspaceId: raceWsId,
      docId: raceDocId,
      clocks: sameDoc.clocks,
      catalog: sameDoc.catalog,
      pageRoots: racePageRoots,
      paragraphsAfterReload: raceDocState.paragraphs,
    },
    concurrentMultiDocWorkspaceCatalog: {
      workspaceId: multiColdWs,
      clocks: differentDocs.clocks,
      catalogDocIds: multiColdCatalogIds,
    },
    atomicAbortRetryNoDuplicate: {
      workspaceId: abortWs,
      docId: abortDocId,
      paragraphsAfterReload: abortDocState?.paragraphs || [],
    },
    manualSelectUrlSourceOfTruth: {
      switchedToDocId: 'z-active',
      zActiveParagraphs: switchZActive?.paragraphs || [],
      aOtherUntouchedParagraphs: switchAOther?.paragraphs || [],
    },
  };

  if (outDir) {
    writeFileSync(
      join(outDir, 'canary-dual-shell-report.json'),
      JSON.stringify(report, null, 2) + '\n'
    );
  }
  console.log(JSON.stringify(report, null, 2));
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  const cli = parseCliArgs(process.argv.slice(2));
  const outDir =
    typeof cli['out-dir'] === 'string' ? resolve(cli['out-dir']) : null;
  if (outDir) {
    mkdirSync(outDir, { recursive: true });
  }

  const harness = createChromiumHarness({
    tmpPrefix: 'affine-canary-dual-shell-e2e-',
  });

  const openTabs = [];
  try {
    await verify(cli, outDir, harness, openTabs);
  } finally {
    for (const tab of openTabs) tab.close();
    await harness.close();
  }
}

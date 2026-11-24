import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { stageCanaryDualShell } from '../scripts/stage-canary-dual-shell.mjs';
import { stageVerificationBundle } from '../scripts/verify-canary-dual-shell-e2e.mjs';
import { verifyZeroThirdPartyJs } from '../scripts/verify-zero-third-party-js.mjs';
import { createA11yTree } from '../src/a11y.js';
import {
  bootWebHost,
  buildLegacyFallbackUrl,
  createGpuRecoveryController,
  createSafeAreaTracker,
  createSandboxedEmbedIframe,
  detectGraphicsSupport,
  flushBeforeNavigation,
  flushPendingBeforeRedirect,
  focusImeInGesture,
  hideRuntimeFatal,
  isLegacyShellUrl,
  observeSafeAreaProbe,
  removeBootSkeleton,
  sanitizeEmbedSandbox,
  showBootFatal,
  validateEmbedSrc,
} from '../src/host.js';
import { createIdbWorkspaceStorage } from '../src/idb-storage.js';
import {
  buildPdfPageCacheKey,
  createPdfPreviewClient,
} from '../src/pdf-client.js';
import {
  attachImeSelectionGuard,
  computeSelectionOverlayLayout,
  createSelectionOverlayController,
  drawSelectionOverlay,
  executeClipboardAction,
  resolveSelectionLocale,
  SELECTION_MENU_FONT,
} from '../src/selection-overlay.js';
import {
  bootSignInPage,
  classifyAuthRoute,
  isAllowedRedirectTarget,
  maybeLoadTurnstile,
  submitSignInForm,
  TURNSTILE_SCRIPT_URL,
} from '../src/sign-in.js';
import {
  buildWorkerBootstrapSource,
  createWorkerLoader,
} from '../src/worker-loader.js';
import { startPreviewWorker } from '../src/workers/preview-worker-core.js';
import { writeWasmFixture } from './dual-shell-wasm-fixture.mjs';

const WEB_ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const HOSTS_ROOT = resolve(WEB_ROOT, '..');

async function drainMicrotasks(ticks = 16) {
  for (let i = 0; i < ticks; i += 1) {
    await Promise.resolve();
  }
}

function walkFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkFiles(full));
    } else if (entry.isFile()) {
      out.push(full);
    }
  }
  return out;
}

void test('static gate: zero package.json, wasm-safe CSP, and DOM whitelist', () => {
  const hostFiles = walkFiles(HOSTS_ROOT);
  const forbiddenPkg = hostFiles.filter(
    file => file.endsWith('/package.json') || file.endsWith('/yarn.lock')
  );
  assert.deepEqual(forbiddenPkg, []);

  const srcDir = join(WEB_ROOT, 'src');
  const srcFiles = walkFiles(srcDir).filter(file => file.endsWith('.js'));
  assert.ok(srcFiles.length >= 3);

  const importRe = /^\s*import\s+[^'"]*from\s+['"]([^'"]+)['"]/gm;
  const createElRe = /createElement\(\s*['"]([^'"]+)['"]\s*\)/g;
  const allowedTags = new Set(['canvas', 'iframe', 'script', 'div', 'button']);

  for (const file of srcFiles) {
    const text = readFileSync(file, 'utf8');
    for (const match of text.matchAll(importRe)) {
      const specifier = match[1];
      assert.ok(
        specifier.startsWith('./') || specifier.startsWith('../'),
        `${file}: external import "${specifier}" is forbidden`
      );
    }
    for (const match of text.matchAll(createElRe)) {
      const tag = match[1].toLowerCase();
      assert.ok(allowedTags.has(tag), `${file}: unexpected created tag ${tag}`);
      if (tag === 'script') {
        assert.ok(
          file.endsWith('/sign-in.js'),
          `script creation is only allowed in sign-in.js, found in ${file}`
        );
      }
      if (tag === 'button') {
        assert.ok(
          file.endsWith('/sign-in.js') || file.endsWith('/host.js'),
          `button creation is only allowed in sign-in.js or host.js, found in ${file}`
        );
      }
      if (tag === 'div') {
        assert.ok(
          file.endsWith('/a11y.js') || file.endsWith('/host.js'),
          `div creation is only allowed in a11y.js or host.js, found in ${file}`
        );
      }
    }
  }

  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  assert.match(
    indexHtml,
    /script-src 'self' 'wasm-unsafe-eval' 'sha256-[\w+/]{43}=';/
  );
  assert.ok(!indexHtml.includes('challenges.cloudflare.com'));
  assert.ok(indexHtml.includes('<canvas id="app-canvas"'));
  assert.ok(indexHtml.includes('<textarea\n      id="ime"'));
  assert.ok(indexHtml.includes('font-size: 16px'));
  assert.ok(indexHtml.includes('touch-action: none'));
  assert.equal(
    (indexHtml.match(/id="safe-area-probe"/g) || []).length,
    1,
    'index.html must contain exactly one safe-area probe'
  );
  assert.ok(indexHtml.includes('<div id="embed-layer"></div>'));
  assert.ok(
    indexHtml.includes(
      '<div id="a11y-tree" role="application" aria-label="AFFiNE workspace"></div>'
    )
  );
  assert.ok(indexHtml.includes('"mermaid"'));
  assert.ok(indexHtml.includes('"math"'));
  assert.ok(indexHtml.includes('"typst"'));
  assert.ok(indexHtml.includes('"pdf"'));
  assert.ok(!indexHtml.includes('.woff2'));
  assert.ok(
    indexHtml.includes('<script type="module" src="/src/host.js"></script>')
  );
  assert.equal(
    new URL(
      '/src/host.js',
      'https://app.affine.pro/workspace/ws-1/doc-2'
    ).toString(),
    'https://app.affine.pro/src/host.js'
  );

  const signInHtml = readFileSync(join(WEB_ROOT, 'sign-in.html'), 'utf8');
  assert.ok(signInHtml.includes('autocomplete="username"'));
  assert.ok(signInHtml.includes('autocomplete="current-password"'));
  assert.ok(signInHtml.includes('autocomplete="one-time-code"'));
  assert.ok(
    signInHtml.includes('<script type="module" src="/src/sign-in.js"></script>')
  );
  assert.ok(
    !signInHtml.includes('<script src="https://challenges.cloudflare.com')
  );
  assert.ok(existsSync(join(WEB_ROOT, 'AGENTS.md')));
  assert.equal(
    readFileSync(join(WEB_ROOT, 'CLAUDE.md'), 'utf8').trim(),
    '@AGENTS.md'
  );
});

void test('safe-area probe notifies on left-to-right notch flip', () => {
  const seen = [];
  const tracker = createSafeAreaTracker(insets => seen.push(insets));

  assert.equal(tracker.update({ top: 0, right: 0, bottom: 0, left: 47 }), true);
  assert.equal(tracker.update({ top: 0, right: 47, bottom: 0, left: 0 }), true);
  assert.equal(
    tracker.update({ top: 0, right: 47, bottom: 0, left: 0 }),
    false
  );
  assert.equal(
    tracker.update({ top: 0, right: 47.5, bottom: 0, left: 0 }),
    true
  );

  assert.deepEqual(seen, [
    { top: 0, right: 0, bottom: 0, left: 47 },
    { top: 0, right: 47, bottom: 0, left: 0 },
    { top: 0, right: 47.5, bottom: 0, left: 0 },
  ]);

  let cssPadding = {
    'padding-top': '0px',
    'padding-right': '0px',
    'padding-bottom': '0px',
    'padding-left': '47px',
  };
  const listeners = new Map();
  const makeTarget = () => ({
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    removeEventListener(type) {
      listeners.delete(type);
    },
  });
  const fakeProbe = makeTarget();
  const fakeWin = {
    ...makeTarget(),
    visualViewport: makeTarget(),
    getComputedStyle: () => ({
      getPropertyValue: prop => cssPadding[prop] || '0px',
    }),
  };

  const domSeen = [];
  const obs = observeSafeAreaProbe(fakeWin, fakeProbe, v => domSeen.push(v));
  cssPadding = {
    'padding-top': '0px',
    'padding-right': '47px',
    'padding-bottom': '0px',
    'padding-left': '0px',
  };
  listeners.get('transitionrun')();
  obs.dispose();

  assert.deepEqual(domSeen, [
    { top: 0, right: 0, bottom: 0, left: 47 },
    { top: 0, right: 47, bottom: 0, left: 0 },
  ]);
});

void test('focusImeInGesture focuses #ime synchronously with 16px font', () => {
  const events = [];
  const fakeIme = {
    style: { fontSize: '12px' },
    readOnly: true,
    inputMode: '',
    enterKeyHint: '',
    focus(opts) {
      events.push({ type: 'focus', preventScroll: opts?.preventScroll });
    },
  };

  queueMicrotask(() => events.push({ type: 'microtask' }));
  const ok = focusImeInGesture(fakeIme, {
    inputMode: 'text',
    enterKeyHint: 'done',
  });

  assert.equal(ok, true);
  assert.equal(fakeIme.style.fontSize, '16px');
  assert.equal(fakeIme.readOnly, false);
  assert.equal(events.length, 1);
  assert.deepEqual(events[0], { type: 'focus', preventScroll: true });
});

void test('flushBeforeNavigation aborts on flush failure and navigates on success', async () => {
  const calls = [];
  const failed = await flushBeforeNavigation({
    pauseInput: () => calls.push('pause'),
    flushPendingWrites: async () => {
      calls.push('flush-fail');
      throw new Error('offline-idb-locked');
    },
    navigate: url => calls.push(`nav:${url}`),
    resumeInput: () => calls.push('resume'),
    targetUrl: '/sign-in',
  });

  assert.equal(failed.navigated, false);
  assert.ok(failed.reason?.includes('offline-idb-locked'));
  assert.deepEqual(calls, ['pause', 'flush-fail', 'resume']);

  const okCalls = [];
  const succeeded = await flushBeforeNavigation({
    pauseInput: () => okCalls.push('pause'),
    flushPendingWrites: async () => {
      okCalls.push('flush-ok');
      return { ok: true };
    },
    navigate: url => okCalls.push(`nav:${url}`),
    targetUrl: '/sign-in',
  });

  assert.deepEqual(succeeded, { navigated: true });
  assert.deepEqual(okCalls, ['pause', 'flush-ok', 'nav:/sign-in']);
});

void test('offscreen GPU probe, OAuth fallback loop guard, and strict embed CSP', async () => {
  let primaryCanvasTouched = false;
  let offscreenProbed = false;
  const fakeDoc = {
    createElement(tag) {
      if (tag === 'canvas') {
        offscreenProbed = true;
        return { getContext: () => null };
      }
      return {};
    },
    getElementById(id) {
      if (id === 'app-canvas') {
        return {
          getContext() {
            primaryCanvasTouched = true;
            return null;
          },
        };
      }
      if (id === 'boot') return { dataset: {} };
      if (id === 'boot-message') return { textContent: '' };
      if (id === 'ime') return { readOnly: false };
      return null;
    },
  };

  const graphics = detectGraphicsSupport(fakeDoc, {});
  assert.deepEqual(graphics, {
    webgpu: false,
    webgl2: false,
    supported: false,
  });
  assert.equal(offscreenProbed, true);
  assert.equal(primaryCanvasTouched, false);

  // Unconsumed OAuth code and state stay intact on initial GPU fallback.
  const preserved = buildLegacyFallbackUrl(
    'https://app.affine.pro/oauth/callback?code=once-123&state=s1&workspace=ws1#done'
  );
  assert.equal(preserved.oauthCodeStripped, false);
  const parsedPreserved = new URL(preserved.url);
  assert.equal(parsedPreserved.searchParams.get('shell'), 'legacy');
  assert.equal(parsedPreserved.searchParams.get('code'), 'once-123');
  assert.equal(parsedPreserved.searchParams.get('state'), 's1');
  assert.equal(parsedPreserved.hash, '#done');

  // Consumed OAuth code and state are both stripped on runtime GPU loss.
  const stripped = buildLegacyFallbackUrl(
    'https://app.affine.pro/oauth/callback?code=once-123&state=s1&workspace=ws1',
    { codeConsumed: true }
  );
  assert.equal(stripped.oauthCodeStripped, true);
  assert.equal(new URL(stripped.url).searchParams.has('code'), false);
  assert.equal(new URL(stripped.url).searchParams.has('state'), false);
  assert.equal(new URL(stripped.url).searchParams.get('workspace'), 'ws1');

  // Already on ?shell=legacy must show fatal error instead of redirect loop.
  assert.equal(isLegacyShellUrl('https://app.affine.pro/?shell=legacy'), true);
  const loopAssigned = [];
  const loopRes = await bootWebHost({
    win: {
      navigator: {},
      location: {
        href: 'https://app.affine.pro/?shell=legacy',
        assign: url => loopAssigned.push(url),
      },
    },
    doc: fakeDoc,
  });
  assert.equal(loopRes?.fatal, true);
  assert.equal(loopAssigned.length, 0);

  // Strict sandbox allowlist and CSP-aligned embed URL validation.
  assert.equal(
    sanitizeEmbedSandbox(
      'allow-scripts allow-same-origin allow-top-navigation allow-forms'
    ),
    'allow-scripts allow-forms'
  );
  assert.equal(sanitizeEmbedSandbox(undefined), 'allow-scripts');

  for (const allowed of ['blob:https://app.affine.pro/123', 'about:blank']) {
    assert.equal(validateEmbedSrc(allowed), allowed);
  }
  for (const rejected of [
    'https://example.com/embed',
    'http://localhost:8080/preview',
    'javascript:alert(1)',
    'data:text/html,<script>alert(1)</script>',
    'vbscript:msgbox(1)',
    '',
  ]) {
    assert.throws(() => validateEmbedSrc(rejected));
  }

  const appended = [];
  const attrs = new Map();
  const embedDoc = {
    createElement: tag => ({
      tag,
      src: '',
      setAttribute: (k, v) => attrs.set(k, v),
    }),
  };
  createSandboxedEmbedIframe(
    embedDoc,
    { append: node => appended.push(node) },
    {
      src: 'blob:https://app.affine.pro/123',
      sandbox: 'allow-scripts allow-same-origin allow-top-navigation',
    }
  );
  assert.equal(appended.length, 1);
  assert.equal(attrs.get('sandbox'), 'allow-scripts');
});

void test('sign-in real /api/auth/captcha contract and JSON submit with captcha headers', async () => {
  const routes = [
    ['/sign-in', 'sign-in'],
    ['/magic-link', 'magic-link'],
    ['/oauth/callback', 'oauth'],
    ['/redirect-proxy', 'redirect-proxy'],
    ['/open-app/doc/123', 'open-app'],
  ];
  for (const [pathname, expected] of routes) {
    assert.equal(classifyAuthRoute(pathname), expected);
  }

  const injected = [];
  const fakeDoc = {
    head: { append: node => injected.push(node) },
    querySelectorAll: () => injected,
    createElement: tag => ({ tag, src: '', async: false, defer: false }),
  };
  const container = { dataset: {} };

  // No challenge (empty siteKey / 404).
  const skipped = await maybeLoadTurnstile({
    fetchImpl: async () => ({
      ok: true,
      json: async () => ({}),
    }),
    documentRef: fakeDoc,
    container,
  });
  assert.equal(skipped.loaded, false);
  assert.equal(injected.length, 0);

  // Real backend contract: { provider: 'turnstile', siteKey, action }.
  let capturedToken = null;
  const fakeWin = {
    turnstile: {
      render(_el, opts) {
        assert.equal(opts.sitekey, '0x4AAAAAA-real');
        assert.equal(opts.action, 'auth-sign-in');
        opts.callback('turnstile-token-xyz');
      },
    },
  };
  const loaded = await maybeLoadTurnstile({
    fetchImpl: async () => ({
      ok: true,
      json: async () => ({
        provider: 'turnstile',
        siteKey: '0x4AAAAAA-real',
        action: 'auth-sign-in',
      }),
    }),
    documentRef: fakeDoc,
    windowRef: fakeWin,
    container,
    onToken: tok => {
      capturedToken = tok;
    },
  });
  assert.deepEqual(loaded, {
    loaded: true,
    provider: 'turnstile',
    siteKey: '0x4AAAAAA-real',
    action: 'auth-sign-in',
  });
  assert.equal(capturedToken, 'turnstile-token-xyz');
  assert.equal(injected.length, 1);
  assert.equal(injected[0].src, TURNSTILE_SCRIPT_URL);

  // JSON submit with captcha headers.
  const requests = [];
  const res = await submitSignInForm({
    fetchImpl: async (url, init) => {
      requests.push({ url, init });
      return { ok: true, status: 200 };
    },
    email: 'user@example.com',
    password: 'secret',
    captchaProvider: 'turnstile',
    captchaToken: capturedToken,
  });
  assert.deepEqual(res, { ok: true, status: 200, method: 'password' });
  assert.equal(requests.length, 1);
  assert.equal(requests[0].init.headers['content-type'], 'application/json');
  assert.equal(requests[0].init.headers['x-affine-client-kind'], 'web');
  assert.equal(requests[0].init.headers['x-captcha-provider'], 'turnstile');
  assert.equal(
    requests[0].init.headers['x-captcha-token'],
    'turnstile-token-xyz'
  );

  // Full bootSignInPage submit interception without challenge.
  const formListeners = new Map();
  const signInPosts = [];
  const pageDoc = {
    head: { append() {} },
    querySelectorAll: () => [],
    createElement: tag => ({ tag }),
    getElementById(id) {
      if (id === 'sign-in-form') {
        return {
          getAttribute: () => '/api/auth/sign-in',
          addEventListener: (ev, fn) => formListeners.set(ev, fn),
        };
      }
      if (id === 'email') return { value: 'a@b.com' };
      if (id === 'password') return { value: 'pw' };
      if (id === 'auth-status') return { textContent: '' };
      return null;
    },
  };
  await bootSignInPage({
    win: {
      location: { pathname: '/sign-in' },
      fetch: async () => ({ ok: false }),
    },
    doc: pageDoc,
    fetchImpl: async (url, init) => {
      if (url === '/api/auth/captcha') {
        return { ok: false, status: 404, json: async () => ({}) };
      }
      signInPosts.push({ url, init });
      return { ok: true, status: 200 };
    },
  });
  let prevented = false;
  await formListeners.get('submit')({
    preventDefault() {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  assert.equal(signInPosts.length, 1);
  assert.equal(signInPosts[0].init.headers['x-captcha-token'], undefined);
});

void test('worker loader spawns 4 independent workers via blob bootstrap anchored to site root', async () => {
  const manifest = {
    shellVersion: 'mobile-v1',
    buildHash: 'abc1234',
    workers: {
      mermaid: {
        script: '/assets/mermaid-worker.abc1234.js',
        wasm: '/assets/mermaid-worker.abc1234.wasm',
      },
      math: {
        script: '/assets/math-worker.abc1234.js',
        wasm: '/assets/math-worker.abc1234.wasm',
      },
      typst: {
        script: '/assets/typst-worker.abc1234.js',
        wasm: '/assets/typst-worker.abc1234.wasm',
      },
      pdf: {
        script: '/assets/pdf-worker.abc1234.js',
        wasm: '/assets/pdf-worker.abc1234.wasm',
      },
    },
    fonts: {
      cjk: './assets/fonts/noto-cjk.ttf',
    },
  };

  const created = [];
  const blobs = [];
  const loader = createWorkerLoader(manifest, {
    baseUrl: 'https://app.affine.pro/workspace/ws-123/doc-456',
    createObjectURL: blob => {
      blobs.push(blob);
      return `blob:https://app.affine.pro/worker-${blobs.length}`;
    },
    createWorker: (url, opts) => {
      const worker = { url, opts };
      created.push(worker);
      return worker;
    },
    fetchImpl: async url => ({
      ok: true,
      arrayBuffer: async () => new TextEncoder().encode(url).buffer,
    }),
  });

  // Mutating caller object cannot alter frozen manifest.
  manifest.buildHash = 'mutated';

  // Nested route /workspace/ws-123/doc-456 must resolve to site root /assets/...
  assert.deepEqual(loader.resolveWorkerAssets('mermaid'), {
    script: 'https://app.affine.pro/assets/mermaid-worker.abc1234.js',
    wasm: 'https://app.affine.pro/assets/mermaid-worker.abc1234.wasm',
  });
  assert.deepEqual(loader.resolveWorkerAssets('math'), {
    script: 'https://app.affine.pro/assets/math-worker.abc1234.js',
    wasm: 'https://app.affine.pro/assets/math-worker.abc1234.wasm',
  });
  assert.deepEqual(loader.resolveWorkerAssets('typst'), {
    script: 'https://app.affine.pro/assets/typst-worker.abc1234.js',
    wasm: 'https://app.affine.pro/assets/typst-worker.abc1234.wasm',
  });
  assert.deepEqual(loader.resolveWorkerAssets('pdf'), {
    script: 'https://app.affine.pro/assets/pdf-worker.abc1234.js',
    wasm: 'https://app.affine.pro/assets/pdf-worker.abc1234.wasm',
  });
  assert.equal(
    loader.resolveFontUrl('cjk'),
    'https://app.affine.pro/assets/fonts/noto-cjk.ttf?v=abc1234'
  );

  const w1 = loader.loadWorker('mermaid');
  const w2 = loader.loadWorker('mermaid');
  assert.equal(w1, w2);
  assert.equal(created.length, 1);
  assert.ok(created[0].url.startsWith('blob:'));
  const bootstrapText = await blobs[0].text();
  assert.ok(
    bootstrapText.includes('AFFINE_HOST_ORIGIN = "https://app.affine.pro"')
  );
  assert.ok(bootstrapText.includes('mermaid-worker.abc1234.wasm'));
  assert.ok(
    bootstrapText.includes(
      'await import("https://app.affine.pro/assets/mermaid-worker.abc1234.js")'
    )
  );
});

void test('worker bootstrap dynamic await import exposes globals before child evaluation and replays early messages', async () => {
  const childSource = [
    'globalThis.__AFFINE_WORKER_CHILD_SEEN__ = {',
    '  origin: globalThis.AFFINE_HOST_ORIGIN,',
    '  wasm: globalThis.AFFINE_WORKER_WASM_URL,',
    '  messages: [],',
    '};',
    "globalThis.addEventListener('message', ev => {",
    '  globalThis.__AFFINE_WORKER_CHILD_SEEN__.messages.push(ev.data);',
    '});',
  ].join('\n');
  const childDataUrl = `data:text/javascript;base64,${Buffer.from(childSource).toString('base64')}`;
  const bootstrap = buildWorkerBootstrapSource(
    'https://app.affine.pro',
    childDataUrl,
    'https://app.affine.pro/assets/mermaid-worker.abc1234.wasm'
  );
  const bootstrapUrl = `data:text/javascript;base64,${Buffer.from(bootstrap).toString('base64')}`;

  delete globalThis.AFFINE_HOST_ORIGIN;
  delete globalThis.AFFINE_WORKER_WASM_URL;
  delete globalThis.__AFFINE_WORKER_CHILD_SEEN__;

  const origAdd = globalThis.addEventListener;
  const origRemove = globalThis.removeEventListener;
  const origDispatch = globalThis.dispatchEvent;
  const listeners = new Set();
  let sentEarly = false;
  globalThis.addEventListener = (_t, fn) => {
    listeners.add(fn);
    if (!sentEarly) {
      sentEarly = true;
      // Simulate a message arriving after bootstrap registers its queue listener
      // and while `await import(childDataUrl)` is in flight.
      queueMicrotask(() => {
        globalThis.dispatchEvent(
          new MessageEvent('message', { data: { id: 99, early: true } })
        );
      });
    }
  };
  globalThis.removeEventListener = (_t, fn) => listeners.delete(fn);
  globalThis.dispatchEvent = ev => {
    for (const fn of listeners) fn(ev);
    return true;
  };

  try {
    await import(bootstrapUrl);

    assert.deepEqual(globalThis.__AFFINE_WORKER_CHILD_SEEN__, {
      origin: 'https://app.affine.pro',
      wasm: 'https://app.affine.pro/assets/mermaid-worker.abc1234.wasm',
      messages: [{ id: 99, early: true }],
    });
  } finally {
    globalThis.addEventListener = origAdd;
    globalThis.removeEventListener = origRemove;
    globalThis.dispatchEvent = origDispatch;
    delete globalThis.AFFINE_HOST_ORIGIN;
    delete globalThis.AFFINE_WORKER_WASM_URL;
    delete globalThis.__AFFINE_WORKER_CHILD_SEEN__;
  }
});

void test('index.html default-app-entry paints first frame on #app-canvas before removing #boot and tracks OAuth/GPU loss', async () => {
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const manifestMatch = indexHtml.match(
    /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
  );
  assert.ok(manifestMatch, 'index.html must embed #affine-build-manifest');
  const manifestJson = manifestMatch[1].trim();
  const parsedManifest = JSON.parse(manifestJson);
  assert.equal(parsedManifest.appEntryJs, '/src/default-app-entry.js');

  let probeWidth = 0;
  let probeHeight = 0;
  let loseContextCalls = 0;
  let bootRemoved = false;
  let primaryContextRequests = 0;
  let primaryClearCalls = 0;
  let bootRemovedAtClearTime = null;
  const canvasListeners = new Map();
  const newCanvasListeners = new Map();
  const makeCanvas = listenerMap => ({
    width: 320,
    height: 640,
    getContext(kind) {
      primaryContextRequests += 1;
      if (kind === 'webgl2') {
        return {
          COLOR_BUFFER_BIT: 0x4000,
          clearColor() {},
          clear() {
            primaryClearCalls += 1;
            bootRemovedAtClearTime = bootRemoved;
          },
        };
      }
      return null;
    },
    addEventListener: (ev, fn) => listenerMap.set(ev, fn),
    removeEventListener: ev => listenerMap.delete(ev),
  });
  const initialCanvas = makeCanvas(canvasListeners);
  const replacementCanvas = makeCanvas(newCanvasListeners);

  const fakeDoc = {
    createElement(tag) {
      if (tag === 'canvas') {
        const probe = {
          set width(v) {
            probeWidth = v;
          },
          set height(v) {
            probeHeight = v;
          },
          getContext(kind) {
            if (kind === 'webgl2') {
              return {
                getExtension(name) {
                  assert.equal(name, 'WEBGL_lose_context');
                  return {
                    loseContext() {
                      loseContextCalls += 1;
                    },
                  };
                },
              };
            }
            return null;
          },
        };
        return probe;
      }
      return {};
    },
    getElementById(id) {
      if (id === 'affine-build-manifest') return { textContent: manifestJson };
      if (id === 'app-canvas') return initialCanvas;
      if (id === 'ime') return { readOnly: false };
      if (id === 'boot') {
        return {
          dataset: {},
          remove() {
            bootRemoved = true;
          },
        };
      }
      return null;
    },
    querySelectorAll: () => [],
  };

  const assignedUrls = [];
  const fakeWin = {
    navigator: {},
    location: {
      href: 'https://app.affine.pro/oauth/callback?code=live-code&state=s1',
      assign: url => assignedUrls.push(url),
    },
  };

  const handle = await bootWebHost({
    win: fakeWin,
    doc: fakeDoc,
    importModule: async specifier => {
      assert.equal(
        specifier,
        'https://app.affine.pro/src/default-app-entry.js?v=dev-local'
      );
      globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
      try {
        await import('../src/default-app-entry.js');
      } finally {
        delete globalThis.__AFFINE_WEB_HOST__;
      }
    },
  });

  assert.equal(probeWidth, 1);
  assert.equal(probeHeight, 1);
  assert.equal(loseContextCalls, 1);
  assert.ok(primaryContextRequests >= 1);
  assert.equal(primaryClearCalls, 1);
  assert.equal(bootRemovedAtClearTime, false);
  assert.equal(bootRemoved, true);
  assert.ok(canvasListeners.has('webglcontextlost'));

  // An async entry that has not yet painted a frame must NOT have #boot prematurely removed.
  let unreadyBootRemoved = false;
  await bootWebHost({
    win: {
      navigator: {},
      location: {
        href: 'https://app.affine.pro/workspace/ws-1/doc-2',
        assign: () => {},
      },
    },
    doc: {
      ...fakeDoc,
      getElementById(id) {
        if (id === 'boot') {
          return {
            dataset: {},
            remove() {
              unreadyBootRemoved = true;
            },
          };
        }
        return fakeDoc.getElementById(id);
      },
    },
    importModule: async () => {},
  });
  assert.equal(unreadyBootRemoved, false);

  // Rebinding canvas moves the listener to the new canvas.
  handle.bindCanvas(replacementCanvas);
  assert.equal(canvasListeners.has('webglcontextlost'), false);
  assert.equal(newCanvasListeners.has('webglcontextlost'), true);

  // Before markOAuthCodeConsumed(), GPU loss preserves single-use OAuth code and state.
  await handle.handleRuntimeGpuLoss();
  assert.equal(assignedUrls.length, 1);
  assert.equal(new URL(assignedUrls[0]).searchParams.get('code'), 'live-code');
  assert.equal(new URL(assignedUrls[0]).searchParams.get('state'), 's1');
  assert.equal(new URL(assignedUrls[0]).searchParams.get('shell'), 'legacy');

  // After markOAuthCodeConsumed(), WebGPU device.lost on a fresh host strips both code and state.
  const handle2 = await bootWebHost({
    win: fakeWin,
    doc: fakeDoc,
    importModule: async () => {},
  });
  handle2.markOAuthCodeConsumed();
  let resolveLost;
  const lostPromise = new Promise(r => {
    resolveLost = r;
  });
  handle2.bindWebGpuDevice({ lost: lostPromise });
  resolveLost({ reason: 'destroyed' });
  await new Promise(r => setTimeout(r, 10));
  assert.equal(assignedUrls.length, 2);
  assert.equal(new URL(assignedUrls[1]).searchParams.has('code'), false);
  assert.equal(new URL(assignedUrls[1]).searchParams.has('state'), false);
  assert.equal(new URL(assignedUrls[1]).searchParams.get('shell'), 'legacy');
});

void test('default-app-entry falls back to legacy or fatal when navigator.gpu adapter and canvas contexts all fail', async () => {
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const manifestMatch = indexHtml.match(
    /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
  );
  const manifestJson = manifestMatch[1].trim();

  async function runWithNullContexts(href, tag) {
    const assigned = [];
    const bootEl = {
      dataset: { state: 'loading' },
      remove() {
        bootEl.removed = true;
      },
      removed: false,
    };
    const msgEl = { textContent: '' };
    const deadCanvas = {
      width: 320,
      height: 640,
      getContext: () => null,
      addEventListener() {},
      removeEventListener() {},
    };
    const fakeDoc = {
      createElement: () => ({ getContext: () => null }),
      getElementById(id) {
        if (id === 'affine-build-manifest')
          return { textContent: manifestJson };
        if (id === 'app-canvas') return deadCanvas;
        if (id === 'ime') return { readOnly: false };
        if (id === 'boot') return bootEl;
        if (id === 'boot-message') return msgEl;
        return null;
      },
      querySelectorAll: () => [],
    };
    const fakeWin = {
      navigator: {
        gpu: {
          requestAdapter: async () => null,
        },
      },
      location: {
        href,
        assign: url => assigned.push(url),
      },
    };

    const origNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
    Object.defineProperty(globalThis, 'navigator', {
      value: fakeWin.navigator,
      configurable: true,
    });
    try {
      await bootWebHost({
        win: fakeWin,
        doc: fakeDoc,
        importModule: async () => {
          globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
          try {
            await import(`../src/default-app-entry.js?null-ctx=${tag}`);
          } finally {
            delete globalThis.__AFFINE_WEB_HOST__;
          }
        },
      });
    } finally {
      if (origNav) {
        Object.defineProperty(globalThis, 'navigator', origNav);
      } else {
        delete globalThis.navigator;
      }
    }
    return { assigned, bootEl, msgEl };
  }

  // Case A: deep link with unconsumed OAuth code & state -> redirects to legacy preserving both.
  const caseA = await runWithNullContexts(
    'https://app.affine.pro/workspace/ws-1/doc-2?code=c1&state=s1',
    'case-a'
  );
  assert.equal(caseA.bootEl.removed, false);
  assert.equal(caseA.assigned.length, 1);
  const redir = new URL(caseA.assigned[0]);
  assert.equal(redir.searchParams.get('code'), 'c1');
  assert.equal(redir.searchParams.get('state'), 's1');
  assert.equal(redir.searchParams.get('shell'), 'legacy');

  // Case B: already on ?shell=legacy -> marks #boot fatal instead of hanging on loading.
  const caseB = await runWithNullContexts(
    'https://app.affine.pro/workspace/ws-1/doc-2?shell=legacy',
    'case-b'
  );
  assert.equal(caseB.assigned.length, 0);
  assert.equal(caseB.bootEl.dataset.state, 'fatal');
});

void test('sign-in cold-start Turnstile renders on async script load event and submits token', async () => {
  const scriptListeners = new Map();
  const injected = [];
  const formListeners = new Map();
  const posts = [];
  const fakeWin = {
    location: { pathname: '/sign-in' },
    fetch: async () => ({ ok: false }),
  };
  const fakeDoc = {
    head: { append: node => injected.push(node) },
    querySelectorAll: () => injected,
    createElement: tag => ({
      tag,
      src: '',
      async: false,
      defer: false,
      addEventListener: (ev, fn) => scriptListeners.set(ev, fn),
    }),
    getElementById(id) {
      if (id === 'turnstile-container') return { dataset: {} };
      if (id === 'sign-in-form') {
        return {
          getAttribute: () => '/api/auth/sign-in',
          addEventListener: (ev, fn) => formListeners.set(ev, fn),
        };
      }
      if (id === 'email') return { value: 'cold@affine.pro' };
      if (id === 'password') return { value: 'pw' };
      if (id === 'auth-status') return { textContent: '' };
      return null;
    },
  };

  const page = await bootSignInPage({
    win: fakeWin,
    doc: fakeDoc,
    fetchImpl: async (url, init) => {
      if (url === '/api/auth/captcha') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            provider: 'turnstile',
            siteKey: '0x4AAAAAA-cold',
            action: 'sign-in',
          }),
        };
      }
      posts.push({ url, init });
      return { ok: true, status: 200 };
    },
  });

  // Before script finishes loading, token is still null and load listener is attached.
  assert.equal(page.getCaptchaToken(), null);
  assert.ok(scriptListeners.has('load'));

  // Simulate Cloudflare script finishing load and defining window.turnstile.
  fakeWin.turnstile = {
    render(_el, opts) {
      assert.equal(opts.sitekey, '0x4AAAAAA-cold');
      opts.callback('async-turnstile-token');
    },
  };
  scriptListeners.get('load')();
  assert.equal(page.getCaptchaToken(), 'async-turnstile-token');

  await formListeners.get('submit')({ preventDefault() {} });
  assert.equal(posts.length, 1);
  assert.equal(
    posts[0].init.headers['x-captcha-token'],
    'async-turnstile-token'
  );
  assert.equal(posts[0].init.headers['x-captcha-provider'], 'turnstile');
});

void test('gpu recovery controller restores WebGL2 context and trips IDB-flushed fallback on timeout, threshold, or WebGPU failure', async () => {
  let clock = 1000;
  let nextTimerId = 1;
  /** @type {Map<number, { fn: () => void, at: number }>} */
  const timers = new Map();
  const events = [];
  const navigated = [];
  let rebuildShouldSucceed = true;
  let webgl2FallbackOk = true;
  let flushOk = true;
  let pendingCount = 2;

  const controller = createGpuRecoveryController({
    getHref: () =>
      'https://app.affine.pro/workspace/ws-1/doc-2?code=abc&state=st1&tab=doc',
    isOAuthCodeConsumed: () => true,
    pauseInput: () => events.push('pause'),
    resumeInput: () => events.push('resume'),
    freezeFrameLoop: () => events.push('freeze'),
    unfreezeFrameLoop: () => events.push('unfreeze'),
    onContextRestored: () => {
      events.push('rebuild');
      return rebuildShouldSucceed;
    },
    tryWebGl2Fallback: () => {
      events.push('webgl2-fallback');
      return webgl2FallbackOk;
    },
    flushPendingWrites: async () => {
      events.push(`flush:${flushOk ? 'ok' : 'fail'}`);
      if (!flushOk) {
        return { ok: false, pendingCount };
      }
      pendingCount = 0;
      return { ok: true, pendingCount: 0 };
    },
    navigate: url => navigated.push(url),
    showFatal: msg => events.push(`fatal:${msg}`),
    restoreTimeoutMs: 4000,
    maxContextLosses: 3,
    lossWindowMs: 30_000,
    now: () => clock,
    setTimer: (fn, ms) => {
      const id = nextTimerId++;
      timers.set(id, { fn, at: clock + ms });
      return id;
    },
    clearTimer: id => {
      timers.delete(/** @type {number} */ (id));
    },
  });

  // 1. Recoverable webglcontextlost -> webglcontextrestored without reload.
  let prevented = false;
  controller.handleWebGlContextLost({
    preventDefault() {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  assert.equal(controller.getState().status, 'context-lost');
  assert.equal(controller.getState().inputPaused, true);
  assert.equal(controller.getState().frameLoopFrozen, true);
  assert.equal(timers.size, 1);

  const restoreRes = await controller.handleWebGlContextRestored();
  assert.deepEqual(restoreRes, { recovered: true });
  assert.equal(timers.size, 0);
  assert.equal(controller.getState().status, 'ready');
  assert.equal(controller.getState().inputPaused, false);
  assert.equal(controller.getState().frameLoopFrozen, false);
  assert.equal(navigated.length, 0);

  // 2. WebGPU device.lost downgrades to WebGL2 cleanly when available.
  const downgradeRes = await controller.handleWebGpuDeviceLost({
    reason: 'destroyed',
  });
  assert.deepEqual(downgradeRes, { recovered: true, mode: 'webgl2' });
  assert.equal(navigated.length, 0);

  // 3. Unrecoverable restore timeout with failing IDB flush aborts navigation and stays retryable.
  clock += 1000;
  flushOk = false;
  pendingCount = 2;
  controller.handleWebGlContextLost({ preventDefault() {} });
  assert.equal(timers.size, 1);
  const [timerEntry] = [...timers.values()];
  timers.clear();
  timerEntry.fn();
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();

  assert.equal(navigated.length, 0);
  assert.equal(pendingCount, 2);
  assert.equal(controller.getState().status, 'fallback-blocked');
  assert.equal(controller.getState().retryable, true);

  // 4. Retrying fallback after IDB recovers persists pending writes and navigates to legacy.
  flushOk = true;
  const retryRes = await controller.retryFallback();
  assert.deepEqual(retryRes, { navigated: true });
  assert.equal(pendingCount, 0);
  assert.equal(navigated.length, 1);
  const target = new URL(navigated[0]);
  assert.equal(target.searchParams.get('shell'), 'legacy');
  assert.equal(target.searchParams.get('tab'), 'doc');
  assert.equal(target.searchParams.has('code'), false);
  assert.equal(target.searchParams.has('state'), false);

  // 5. Repeated context losses trip circuit breaker immediately at threshold.
  const thresholdNavs = [];
  const thresholdCtrl = createGpuRecoveryController({
    getHref: () => 'https://app.affine.pro/doc/1',
    isOAuthCodeConsumed: () => false,
    pauseInput() {},
    resumeInput() {},
    flushPendingWrites: async () => ({ ok: true, pendingCount: 0 }),
    navigate: url => thresholdNavs.push(url),
    maxContextLosses: 2,
    now: () => 5000,
    setTimer: () => 1,
    clearTimer() {},
  });
  assert.equal(
    thresholdCtrl.handleWebGlContextLost({ preventDefault() {} }).tripped,
    false
  );
  assert.equal(
    thresholdCtrl.handleWebGlContextLost({ preventDefault() {} }).tripped,
    true
  );
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(thresholdNavs.length, 1);
  assert.equal(new URL(thresholdNavs[0]).searchParams.get('shell'), 'legacy');

  // 6. WebGPU device.lost + WebGL2 fallback failure triggers legacy circuit breaker.
  const webgpuNavs = [];
  webgl2FallbackOk = false;
  const webgpuCtrl = createGpuRecoveryController({
    getHref: () => 'https://app.affine.pro/doc/2',
    isOAuthCodeConsumed: () => false,
    pauseInput() {},
    resumeInput() {},
    tryWebGl2Fallback: () => webgl2FallbackOk,
    flushPendingWrites: async () => ({ ok: true, pendingCount: 0 }),
    navigate: url => webgpuNavs.push(url),
  });
  const gpuLostRes = await webgpuCtrl.handleWebGpuDeviceLost({
    reason: 'unknown',
  });
  assert.equal(gpuLostRes.recovered, false);
  assert.equal(gpuLostRes.navigated, true);
  assert.equal(webgpuNavs.length, 1);
});

void test('selection overlay computes non-overlapping bidi handles, safe margins, drag state, and safe clipboard actions', async () => {
  // Table-driven geometry checks: LTR, RTL/bidi close carets, left/right viewport clamping, top flip.
  const cases = [
    {
      name: 'ltr-standard',
      input: {
        viewport: {
          width: 390,
          height: 844,
          safeArea: { top: 44, bottom: 34 },
        },
        rects: [{ x: 60, y: 200, width: 220, height: 24 }],
        caretStart: { x: 60, y: 200, height: 24, dir: 'ltr' },
        caretEnd: { x: 280, y: 200, height: 24, dir: 'ltr' },
      },
      expectedStartFlare: 'left',
      expectedEndFlare: 'right',
      expectedPlacement: 'above',
    },
    {
      name: 'rtl-close-carets-no-overlap',
      input: {
        viewport: { width: 390, height: 844 },
        rects: [{ x: 180, y: 220, width: 6, height: 22 }],
        caretStart: { x: 186, y: 220, height: 22, dir: 'rtl' },
        caretEnd: { x: 180, y: 220, height: 22, dir: 'rtl' },
      },
      expectedStartFlare: 'right',
      expectedEndFlare: 'left',
      expectedPlacement: 'above',
    },
    {
      name: 'top-edge-flips-below-and-clamps-left',
      input: {
        viewport: { width: 390, height: 844, safeArea: { top: 50, left: 0 } },
        rects: [{ x: 4, y: 58, width: 30, height: 22 }],
        caretStart: { x: 4, y: 58, height: 22 },
        caretEnd: { x: 34, y: 58, height: 22 },
      },
      expectedStartFlare: 'left',
      expectedEndFlare: 'right',
      expectedPlacement: 'below',
    },
  ];

  for (const tc of cases) {
    const layout = computeSelectionOverlayLayout(tc.input);
    assert.equal(layout.startHandle.flare, tc.expectedStartFlare, tc.name);
    assert.equal(layout.endHandle.flare, tc.expectedEndFlare, tc.name);
    assert.equal(layout.menu.placement, tc.expectedPlacement, tc.name);
    assert.equal(layout.menu.visible, true, tc.name);
    assert.ok(layout.menu.x >= 12, `${tc.name}: left margin >= 12px`);
    assert.ok(
      layout.menu.x + layout.menu.width <= tc.input.viewport.width - 12,
      `${tc.name}: right margin >= 12px`
    );
    const headDist = Math.abs(
      layout.endHandle.headCx - layout.startHandle.headCx
    );
    assert.ok(
      headDist >= layout.startHandle.radius * 2,
      `${tc.name}: teardrop heads must not overlap`
    );
  }

  // Dragging hides menu and shows loupe; pointerup restores menu and hides loupe.
  const actionsTriggered = [];
  const drags = [];
  const ctrl = createSelectionOverlayController({
    getInput: () => ({
      viewport: { width: 390, height: 844 },
      rects: [{ x: 60, y: 200, width: 200, height: 24 }],
      caretStart: { x: 60, y: 200, height: 24 },
      caretEnd: { x: 260, y: 200, height: 24 },
    }),
    onDragHandle: (handle, x, y) => drags.push({ handle, x, y }),
    onAction: action => actionsTriggered.push(action),
  });

  const initialLayout = ctrl.getLayout();
  assert.ok(initialLayout);
  const copyBtn = initialLayout.menu.items.find(i => i.id === 'copy');
  assert.ok(copyBtn);
  const cx = copyBtn.x + copyBtn.width / 2;
  const cy = copyBtn.y + copyBtn.height / 2;

  // Pointer down records press without firing action yet; sliding off cancels.
  const downSlide = ctrl.onPointerDown(cx, cy);
  assert.equal(downSlide.handled, true);
  assert.deepEqual(actionsTriggered, []);
  ctrl.onPointerMove(5, 800);
  const upSlide = ctrl.onPointerUp(5, 800);
  assert.equal(upSlide.cancelled, true);
  assert.deepEqual(actionsTriggered, []);

  // Pointer down + pointer up on same button fires action on pointerup.
  ctrl.onPointerDown(cx, cy);
  assert.deepEqual(actionsTriggered, []);
  const upConfirm = ctrl.onPointerUp(cx, cy);
  assert.equal(upConfirm.handled, true);
  assert.equal(upConfirm.action, 'copy');
  assert.deepEqual(actionsTriggered, ['copy']);

  // Pointer cancel clears pressed menu state without firing action.
  ctrl.onPointerDown(cx, cy);
  assert.equal(ctrl.onPointerCancel(), true);
  assert.equal(ctrl.getPressedMenuAction(), null);
  assert.deepEqual(actionsTriggered, ['copy']);

  const dragStart = ctrl.onPointerDown(
    initialLayout.endHandle.headCx,
    initialLayout.endHandle.headCy
  );
  assert.equal(dragStart.handled, true);
  assert.equal(ctrl.isDragging(), true);
  assert.equal(ctrl.getLayout().menu.visible, false);
  assert.equal(ctrl.getLayout().loupe.visible, true);
  ctrl.onPointerMove(280, 200);
  assert.equal(drags.length, 1);
  ctrl.onPointerUp();
  assert.equal(ctrl.isDragging(), false);
  assert.equal(ctrl.getLayout().menu.visible, true);
  assert.equal(ctrl.getLayout().loupe.visible, false);

  // Canvas 2D draw smoke test (ensures drawSelectionOverlay executes cleanly).
  const drawOps = [];
  const fakeCtx = new Proxy(
    {},
    {
      get(_target, prop) {
        return (...args) => drawOps.push([String(prop), args.length]);
      },
      set() {
        return true;
      },
    }
  );
  drawSelectionOverlay(/** @type {any} */ (fakeCtx), initialLayout, {
    theme: 'light',
  });
  assert.ok(drawOps.length > 10);

  // Clipboard Cut MUST NOT delete text if clipboard write fails.
  let docText = 'hello world';
  const failedCut = await executeClipboardAction({
    action: 'cut',
    getSelectedText: () => 'world',
    getSelectionToken: () => 'sel-6-11',
    deleteSelection: () => {
      docText = 'hello ';
    },
    isSecureContext: true,
    clipboard: {
      writeText: async () => {
        throw new Error('NotAllowedError');
      },
    },
  });
  assert.equal(failedCut.ok, false);
  assert.equal(docText, 'hello world');

  // Clipboard Cut deletes text only after writeText succeeds with a valid selection token.
  let copiedValue = '';
  const okCut = await executeClipboardAction({
    action: 'cut',
    getSelectedText: () => 'world',
    getSelectionToken: () => 'sel-6-11',
    deleteSelection: () => {
      docText = 'hello ';
    },
    isSecureContext: true,
    clipboard: {
      writeText: async text => {
        copiedValue = text;
      },
    },
  });
  assert.equal(okCut.ok, true);
  assert.equal(copiedValue, 'world');
  assert.equal(docText, 'hello ');

  // Non-HTTPS transient fallback clears #ime value after copy.
  const fakeIme = {
    readOnly: true,
    value: '',
    focus() {},
    setSelectionRange() {},
    addEventListener(type, fn) {
      this._listeners = this._listeners || new Map();
      this._listeners.set(type, fn);
    },
    removeEventListener(type) {
      this._listeners?.delete(type);
    },
  };
  const fallbackCopy = await executeClipboardAction({
    action: 'copy',
    getSelectedText: () => 'fallback-text',
    isSecureContext: false,
    clipboard: null,
    imeEl: /** @type {any} */ (fakeIme),
    doc: /** @type {any} */ ({ execCommand: cmd => cmd === 'copy' }),
  });
  assert.equal(fallbackCopy.ok, true);
  assert.equal(fallbackCopy.method, 'exec-command-fallback');
  assert.equal(fakeIme.value, '');
  assert.equal(fakeIme.readOnly, true);

  // IME selection guard blocks native menu only when overlay is active.
  let overlayActive = true;
  const guard = attachImeSelectionGuard(
    /** @type {any} */ (fakeIme),
    () => overlayActive
  );
  let menuPrevented = false;
  fakeIme._listeners.get('contextmenu')({
    preventDefault() {
      menuPrevented = true;
    },
  });
  assert.equal(menuPrevented, true);
  overlayActive = false;
  menuPrevented = false;
  fakeIme._listeners.get('contextmenu')({
    preventDefault() {
      menuPrevented = true;
    },
  });
  assert.equal(menuPrevented, false);
  guard.dispose();
});

void test('pdf client lazy-spawns worker, deduplicates in-flight renders, evicts offscreen LRU, and locks assetBaseUrl across tabs', async () => {
  // Dual-tab assetBaseUrl + buildId pinning.
  const pinnedLoader = createWorkerLoader(
    {
      shellVersion: 'mobile-v1',
      buildHash: 'ignored-hash',
      buildId: 'build-native-42',
      assetBaseUrl: 'https://app.affine.pro/shells/native-42/',
      workers: {
        mermaid: {
          script: '/src/workers/mermaid-worker.js',
          wasm: '/assets/mermaid-worker.wasm',
        },
        math: {
          script: '/src/workers/math-worker.js',
          wasm: '/assets/math-worker.wasm',
        },
        typst: {
          script: '/src/workers/typst-worker.js',
          wasm: '/assets/typst-worker.wasm',
        },
        pdf: {
          script: '/src/workers/pdf-worker.js',
          wasm: '/assets/pdf-worker.wasm',
        },
      },
      fonts: { latin: '/assets/fonts/inter.ttf' },
    },
    { baseUrl: 'https://app.affine.pro/workspace/ws-1/doc-9' }
  );
  assert.deepEqual(pinnedLoader.resolveWorkerAssets('pdf'), {
    script:
      'https://app.affine.pro/shells/native-42/src/workers/pdf-worker.js?v=build-native-42',
    wasm: 'https://app.affine.pro/shells/native-42/assets/pdf-worker.wasm?v=build-native-42',
  });
  assert.equal(
    pinnedLoader.resolveFontUrl('latin'),
    'https://app.affine.pro/shells/native-42/assets/fonts/inter.ttf?v=build-native-42'
  );

  // Lazy PDF client test with controllable mock worker.
  let spawnCount = 0;
  let terminated = false;
  const posted = [];
  /** @type {Set<(ev: { data: any }) => void>} */
  const msgListeners = new Set();

  const mockWorker = {
    postMessage(msg) {
      posted.push(msg);
    },
    addEventListener(type, fn) {
      if (type === 'message') msgListeners.add(fn);
    },
    removeEventListener(type, fn) {
      if (type === 'message') msgListeners.delete(fn);
    },
    terminate() {
      terminated = true;
    },
  };

  const client = createPdfPreviewClient({
    workerLoader: {
      loadWorker(kind) {
        assert.equal(kind, 'pdf');
        spawnCount += 1;
        return mockWorker;
      },
      terminateWorker() {
        terminated = true;
        return true;
      },
    },
    maxCacheBytes: 32,
  });

  // Zero workers spawned before any PDF request.
  assert.equal(spawnCount, 0);
  assert.equal(client.getStats().workerSpawned, false);

  const emitResponse = data => {
    for (const fn of msgListeners) {
      fn({ data });
    }
  };

  // Concurrent duplicate requests for same (docKey, pageIndex, scale) share 1 RPC.
  const pdfBytes = new Uint8Array([37, 80, 68, 70]);
  const r1 = client.renderPage({
    docKey: 'doc-pdf',
    pdfBytes,
    pageIndex: 0,
    scale: 1,
  });
  const r2 = client.renderPage({
    docKey: 'doc-pdf',
    pdfBytes,
    pageIndex: 0,
    scale: 1,
  });
  const r3 = client.renderPage({
    docKey: 'doc-pdf',
    pdfBytes,
    pageIndex: 1,
    scale: 1,
  });

  // One open message carries the bytes; both page requests follow it at once by docId.
  assert.equal(spawnCount, 1);
  assert.deepEqual(
    posted.map(msg => [msg.op, msg.docId, msg.pageIndex]),
    [
      ['pdf_open', 1, undefined],
      ['pdf_render', 1, 0],
      ['pdf_render', 1, 1],
    ]
  );
  assert.equal(posted[0].pdfBytes, pdfBytes);
  assert.equal(client.getStats().dedupHits, 1);
  assert.equal(client.getStats().openDocs, 1);

  // Resolve out-of-order to verify requestId multiplexing.
  emitResponse({ id: posted[0].id, ok: true, result: { pageCount: 3 } });
  emitResponse({
    id: posted[2].id,
    ok: true,
    result: {
      pageCount: 3,
      widthPx: 2,
      heightPx: 2,
      rgba: new Uint8Array(16).fill(200),
    },
  });
  emitResponse({
    id: posted[1].id,
    ok: true,
    result: {
      pageCount: 3,
      widthPx: 2,
      heightPx: 2,
      rgba: new Uint8Array(16).fill(100),
    },
  });

  const [page0a, page0b, page1] = await Promise.all([r1, r2, r3]);
  assert.equal(page0a.pageCount, 3);
  assert.equal(page0b.rgba[0], 100);
  assert.equal(page1.rgba[0], 200);
  assert.equal(client.getStats().cacheBytes, 32);

  // Page count is already cached (0 extra worker RPCs).
  assert.equal(await client.getPageCount({ docKey: 'doc-pdf', pdfBytes }), 3);
  assert.equal(posted.length, 3);

  // Protect page 0 as visible; rendering page 2 evicts offscreen page 1 first.
  client.setVisibleKeys([buildPdfPageCacheKey('doc-pdf', 0, 1)]);
  const r4 = client.renderPage({
    docKey: 'doc-pdf',
    pdfBytes,
    pageIndex: 2,
    scale: 1,
  });
  assert.equal(posted.length, 4);
  emitResponse({
    id: posted[3].id,
    ok: true,
    result: {
      pageCount: 3,
      widthPx: 2,
      heightPx: 2,
      rgba: new Uint8Array(16).fill(50),
    },
  });
  await r4;
  assert.equal(client.getStats().evictions, 1);
  assert.equal(client.getStats().cacheBytes, 32);

  // Page 0 must still be a cache hit.
  const page0Cached = await client.renderPage({
    docKey: 'doc-pdf',
    pdfBytes,
    pageIndex: 0,
    scale: 1,
  });
  assert.equal(page0Cached.fromCache, true);
  assert.equal(posted.length, 4);

  // New bytes under the same docKey close the old document and drop its count and pages.
  const changedBytes = new Uint8Array([37, 80, 68, 70, 45]);
  const changedCount = client.getPageCount({
    docKey: 'doc-pdf',
    pdfBytes: changedBytes,
  });
  assert.deepEqual(
    posted.slice(4).map(msg => [msg.op, msg.docId]),
    [
      ['pdf_close', 1],
      ['pdf_open', 2],
    ]
  );
  emitResponse({ id: posted[5].id, ok: true, result: { pageCount: 7 } });
  assert.equal(await changedCount, 7);
  assert.equal(client.getStats().cacheEntries, 0);
  // An equal copy of the bytes keeps the open document.
  assert.equal(
    await client.getPageCount({
      docKey: 'doc-pdf',
      pdfBytes: changedBytes.slice(),
    }),
    7
  );
  assert.equal(posted.length, 6);

  client.dispose();
  assert.equal(terminated, true);
  assert.equal(client.getStats().disposed, true);
  assert.equal(client.getStats().cacheEntries, 0);
});

void test('the web host CSP gate requires the exact preview wheel bridge hash', t => {
  const webRoot = mkdtempSync(join(tmpdir(), 'affine-web-csp-'));
  t.after(() => rmSync(webRoot, { recursive: true, force: true }));
  const index = join(webRoot, 'index.html');
  const html = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const hash = html.match(/'sha256-[\w+/]{43}='/)[0];
  const wrongHash = hash.replace(/(?<=sha256-)./, char =>
    char === 'A' ? 'B' : 'A'
  );
  for (const [page, expected] of [
    [html, []],
    [
      html.replace(hash, wrongHash),
      [
        'CSP script-src must include',
        `forbidden CSP script-src token "${wrongHash}"`,
      ],
    ],
    [
      html.replace(hash, `${hash} 'unsafe-inline' blob:`),
      [
        `forbidden CSP script-src token "'unsafe-inline'"`,
        'forbidden CSP script-src token "blob:"',
      ],
    ],
    [
      html.replace(hash, `${hash}; script-src-elem 'self'`),
      ['CSP must use script-src for all scripts'],
    ],
    [
      html.replace('</body>', '<script type="module">start()</script></body>'),
      ['inline executable script is forbidden'],
    ],
  ]) {
    writeFileSync(index, page);
    const { violations } = verifyZeroThirdPartyJs({
      webRoot,
      hostsRoot: webRoot,
    });
    assert.equal(violations.length, expected.length, violations.join('\n'));
    for (const message of expected) {
      assert.ok(violations.some(v => v.includes(`index.html: ${message}`)));
    }
  }
});

void test('verifyZeroThirdPartyJs passes on repo and catches forbidden imports, scripts, and manifests', () => {
  const realReport = verifyZeroThirdPartyJs();
  assert.equal(
    realReport.ok,
    true,
    `Expected 0 violations, got: ${realReport.violations.join('; ')}`
  );
  assert.ok(realReport.checkedFiles >= 8);

  const tmp = mkdtempSync(join(tmpdir(), 'affine-zero-js-gate-'));
  try {
    const fakeWeb = join(tmp, 'web');
    mkdirSync(join(fakeWeb, 'src'), { recursive: true });
    writeFileSync(join(tmp, 'package.json'), '{"name":"bad"}');
    writeFileSync(
      join(fakeWeb, 'src/bad.js'),
      "import {\n  useState,\n} from 'react';\nexport {\n  debounce,\n} from 'lodash';\nconst s = document.createElement('script');\ns.src = 'https://evil.example/a.js';\n"
    );
    writeFileSync(
      join(fakeWeb, 'index.html'),
      '<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="script-src \'self\' https://cdn.evil.com" /></head><body><canvas id="app-canvas"></canvas><div id="floating-menu"></div></body></html>'
    );
    const badReport = verifyZeroThirdPartyJs({
      webRoot: fakeWeb,
      hostsRoot: tmp,
    });
    assert.equal(badReport.ok, false);
    assert.ok(badReport.violations.some(v => v.includes('package.json')));
    assert.ok(badReport.violations.some(v => v.includes('react')));
    assert.ok(badReport.violations.some(v => v.includes('lodash')));
    assert.ok(badReport.violations.some(v => v.includes('cdn.evil.com')));
    assert.ok(badReport.violations.some(v => v.includes('floating-menu')));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

void test('gpu recovery single-flight mutex blocks late restore, deduplicates concurrent losses, pauses timer when hidden, and recreates runtime #boot retry UI', async () => {
  const tick = () => new Promise(r => setTimeout(r, 0));

  // 1. Late webglcontextrestored while fallback flush is in flight must not resume input or overwrite state.
  for (const flushOk of [true, false]) {
    let resolveFlush;
    const log = [];
    const ctrl = createGpuRecoveryController({
      getHref: () => 'https://app.affine.pro/workspace/ws-1',
      isOAuthCodeConsumed: () => false,
      pauseInput: () => log.push('pause'),
      resumeInput: () => log.push('resume'),
      freezeFrameLoop: () => log.push('freeze'),
      unfreezeFrameLoop: () => log.push('unfreeze'),
      flushPendingWrites: () =>
        new Promise(r => {
          log.push('flush-start');
          resolveFlush = () =>
            r({ ok: flushOk, pendingCount: flushOk ? 0 : 1 });
        }),
      navigate: url => log.push(`nav:${new URL(url).search}`),
      showFatal: (_msg, opts) =>
        log.push(`fatal:retry=${Boolean(opts?.retryable)}`),
      onContextRestored: () => true,
    });

    const fallbackPromise = ctrl.triggerFallback('context-restore-timeout');
    assert.equal(ctrl.getState().status, 'fallback-pending');

    const lateRestore = await ctrl.handleWebGlContextRestored();
    assert.equal(lateRestore.recovered, false);
    assert.equal(ctrl.getState().status, 'fallback-pending');
    assert.equal(ctrl.getState().inputPaused, true);
    assert.equal(log.includes('resume'), false);

    // Concurrent loss events during fallback-pending must not start extra flushes.
    ctrl.handleWebGlContextLost({ preventDefault() {} });
    ctrl.handleWebGlContextLost({ preventDefault() {} });
    resolveFlush();
    await fallbackPromise;
    await tick();

    assert.equal(log.filter(x => x === 'flush-start').length, 1);
    assert.equal(log.filter(x => x.startsWith('nav:')).length, flushOk ? 1 : 0);
    assert.equal(
      ctrl.getState().status,
      flushOk ? 'fallback-navigated' : 'fallback-blocked'
    );
  }

  // 2. Visibility hidden pauses restore timeout; visible resumes it.
  let hidden = true;
  let timerCallbacks = [];
  const visCtrl = createGpuRecoveryController({
    getHref: () => 'https://app.affine.pro/doc/1',
    isOAuthCodeConsumed: () => false,
    isDocumentHidden: () => hidden,
    pauseInput() {},
    resumeInput() {},
    flushPendingWrites: async () => ({ ok: true, pendingCount: 0 }),
    navigate() {},
    setTimer: fn => {
      timerCallbacks.push(fn);
      return timerCallbacks.length;
    },
    clearTimer() {
      timerCallbacks = [];
    },
  });
  visCtrl.handleWebGlContextLost({ preventDefault() {} });
  assert.equal(timerCallbacks.length, 0);
  hidden = false;
  visCtrl.handleVisibilityChange(false);
  assert.equal(timerCallbacks.length, 1);

  // 3. Post-boot showBootFatal recreates #boot on doc.body with clickable #gpu-fallback-retry.
  const elements = new Map();
  const makeNode = tag => {
    const node = {
      tag,
      id: '',
      dataset: {},
      style: {},
      textContent: '',
      disabled: false,
      onclick: null,
      children: [],
      setAttribute() {},
      append(child) {
        this.children.push(child);
        if (child.id) elements.set(child.id, child);
      },
      remove() {
        if (this.id) elements.delete(this.id);
        for (const c of this.children) {
          if (c.id) elements.delete(c.id);
        }
      },
    };
    return node;
  };
  const body = makeNode('body');
  const bootInit = makeNode('div');
  bootInit.id = 'boot';
  elements.set('boot', bootInit);
  const fakeDoc = {
    body,
    createElement: makeNode,
    getElementById: id => elements.get(id) || null,
    querySelectorAll: () => [],
  };

  removeBootSkeleton(/** @type {any} */ (fakeDoc));
  assert.equal(fakeDoc.getElementById('boot'), null);

  let retryClicked = 0;
  showBootFatal(
    /** @type {any} */ (fakeDoc),
    'Unable to save pending edits. Tap Retry to try again.',
    {
      retryable: true,
      onRetry: () => {
        retryClicked += 1;
      },
    }
  );
  assert.ok(fakeDoc.getElementById('boot'));
  assert.equal(
    fakeDoc.getElementById('boot-message')?.textContent,
    'Unable to save pending edits. Tap Retry to try again.'
  );
  const retryBtn = fakeDoc.getElementById('gpu-fallback-retry');
  assert.ok(retryBtn);
  retryBtn.onclick();
  assert.equal(retryClicked, 1);
  hideRuntimeFatal(/** @type {any} */ (fakeDoc));
  assert.equal(fakeDoc.getElementById('boot'), null);
});

void test('pdf client keeps at most 8 documents open, waits for room, rejects out-of-range sizes, and reopens after a failed open', async () => {
  /** @type {any[]} */
  const posted = [];
  /** @type {Set<(ev: { data: any }) => void>} */
  const listeners = new Set();
  const client = createPdfPreviewClient({
    workerLoader: {
      loadWorker: () => ({
        postMessage(msg) {
          posted.push(msg);
        },
        addEventListener(type, fn) {
          if (type === 'message') listeners.add(fn);
        },
        removeEventListener(type, fn) {
          if (type === 'message') listeners.delete(fn);
        },
        terminate() {},
      }),
    },
  });
  const answer = (msg, data) => {
    for (const fn of listeners) fn({ data: { id: msg.id, ...data } });
  };
  const opens = () => posted.filter(msg => msg.op === 'pdf_open');
  // Runs every pending promise reaction before the next check.
  const tick = () => new Promise(resolve => setImmediate(resolve));

  const counts = Array.from({ length: 9 }, (_, i) =>
    client.getPageCount({ docKey: `doc-${i}`, pdfBytes: Uint8Array.of(i + 1) })
  );
  assert.equal(opens().length, 8, 'the ninth open waits for room');
  assert.equal(client.getStats().openDocs, 8);

  // An answered open frees its document: the ninth one replaces it.
  answer(opens()[0], { ok: true, result: { pageCount: 1 } });
  assert.equal(await counts[0], 1);
  await tick();
  assert.deepEqual(
    posted.slice(8).map(msg => [msg.op, msg.docId]),
    [
      ['pdf_close', 1],
      ['pdf_open', 9],
    ]
  );
  assert.equal(client.getStats().openDocs, 8);

  // A failed open frees its slot and the next request opens the bytes again.
  answer(opens()[1], { ok: false, error: 'Decryption(PasswordProtected)' });
  await assert.rejects(counts[1], /PasswordProtected/);
  await tick();
  assert.equal(client.getStats().openDocs, 7);
  const retry = client.getPageCount({
    docKey: 'doc-1',
    pdfBytes: Uint8Array.of(2),
  });
  assert.deepEqual([posted.at(-1).op, posted.at(-1).docId], ['pdf_open', 10]);
  answer(posted.at(-1), { ok: true, result: { pageCount: 4 } });
  assert.equal(await retry, 4);

  const before = posted.length;
  for (const pdfBytes of [
    new Uint8Array(0),
    { byteLength: 256 * 1024 * 1024 + 1 },
  ]) {
    await assert.rejects(
      client.getPageCount({
        docKey: 'bad',
        pdfBytes: /** @type {any} */ (pdfBytes),
      }),
      /worker limit/
    );
    await assert.rejects(
      client.renderPage({
        docKey: 'bad',
        pdfBytes: /** @type {any} */ (pdfBytes),
        pageIndex: 0,
      }),
      /worker limit/
    );
  }
  assert.equal(
    posted.length,
    before,
    'out-of-range sizes never reach the worker'
  );
  client.dispose();
  await Promise.allSettled(counts);
});

void test('pdf client recovers from worker error by spawning a fresh worker and protects cached RGBA buffers from caller transfer', async () => {
  let spawnCount = 0;
  let respond = false;
  let currentListeners = null;
  const sentScales = [];

  const makeMockWorker = () => {
    const listeners = { message: new Set(), error: new Set() };
    currentListeners = listeners;
    return {
      postMessage(msg) {
        sentScales.push(msg.scale);
        if (!respond) return;
        queueMicrotask(() => {
          const rgba = new Uint8Array(64).fill(42);
          for (const fn of listeners.message) {
            fn({
              data: {
                id: msg.id,
                ok: true,
                result: { pageCount: 2, widthPx: 4, heightPx: 4, rgba },
              },
            });
          }
        });
      },
      addEventListener: (t, fn) => listeners[t]?.add(fn),
      removeEventListener: (t, fn) => listeners[t]?.delete(fn),
      terminate() {},
    };
  };

  const client = createPdfPreviewClient({
    workerLoader: {
      loadWorker() {
        spawnCount += 1;
        return makeMockWorker();
      },
      terminateWorker() {
        return true;
      },
    },
  });

  const pdfBytes = new Uint8Array(16);
  const failed = client.renderPage({ docKey: 'd1', pdfBytes, pageIndex: 0 });
  for (const fn of currentListeners.error) {
    fn({ message: 'worker crashed' });
  }
  await assert.rejects(failed, /worker crashed/);
  assert.equal(spawnCount, 1);

  // Next request spawns a fresh worker and succeeds; concurrent dedup returns independent buffers.
  respond = true;
  const [pA, pB] = await Promise.all([
    client.renderPage({ docKey: 'd1', pdfBytes, pageIndex: 0, scale: 8 }),
    client.renderPage({ docKey: 'd1', pdfBytes, pageIndex: 0, scale: 4 }),
  ]);
  assert.equal(spawnCount, 2);
  assert.equal(pA.scale, 4);
  assert.equal(pB.scale, 4);
  assert.equal(client.getStats().dedupHits, 1);
  assert.notEqual(pA.rgba, pB.rgba);

  // Transferring caller A's buffer must NOT empty caller B's buffer or the cached entry.
  structuredClone(pA.rgba.buffer, { transfer: [pA.rgba.buffer] });
  assert.equal(pA.rgba.byteLength, 0);
  assert.equal(pB.rgba.byteLength, 64);

  const cached = await client.renderPage({
    docKey: 'd1',
    pdfBytes,
    pageIndex: 0,
    scale: 8,
  });
  assert.equal(cached.fromCache, true);
  assert.equal(cached.scale, 4);
  assert.equal(cached.rgba.byteLength, 64);
  assert.equal(cached.rgba[0], 42);

  // Scale below 0.25 clamps to 0.25 before cache lookup and worker RPC.
  const lowScale = await client.renderPage({
    docKey: 'd1',
    pdfBytes,
    pageIndex: 1,
    scale: 0.1,
  });
  assert.equal(lowScale.scale, 0.25);
  assert.equal(sentScales.at(-1), 0.25);
  client.dispose();
});

void test('stale async restore epoch cannot overwrite fallback-pending, async Cut aborts when selection changes, and WebGPU setScene presents frames', async () => {
  // 1. Stale async onContextRestored resolving after a newer contextlost tripped fallback-pending.
  let resolveRestore;
  let resolveFlush;
  const events = [];
  const ctrl = createGpuRecoveryController({
    getHref: () => 'https://app.affine.pro/workspace/ws-1/doc-1',
    isOAuthCodeConsumed: () => false,
    pauseInput: () => events.push('pause'),
    resumeInput: () => events.push('resume'),
    freezeFrameLoop: () => events.push('freeze'),
    unfreezeFrameLoop: () => events.push('unfreeze'),
    onContextRestored: () =>
      new Promise(r => {
        resolveRestore = () => r(true);
      }),
    flushPendingWrites: () =>
      new Promise(r => {
        events.push('flush-start');
        resolveFlush = () => r({ ok: true, pendingCount: 0 });
      }),
    navigate: url => events.push(`nav:${new URL(url).search}`),
    maxContextLosses: 2,
  });

  ctrl.handleWebGlContextLost({ preventDefault() {} });
  const staleRestorePromise = ctrl.handleWebGlContextRestored();
  // Second loss arrives before async restore finishes -> trips fallback-pending.
  ctrl.handleWebGlContextLost({ preventDefault() {} });
  assert.equal(ctrl.getState().status, 'fallback-pending');

  // Stale restore now resolves true -> must NOT revert status or resume input.
  resolveRestore();
  const staleResult = await staleRestorePromise;
  assert.equal(staleResult.recovered, false);
  assert.equal(ctrl.getState().status, 'fallback-pending');
  assert.equal(ctrl.getState().inputPaused, true);
  assert.equal(events.includes('resume'), false);

  resolveFlush();
  await new Promise(r => setTimeout(r, 0));
  assert.equal(ctrl.getState().status, 'fallback-navigated');

  // 2. Async Cut aborts deleteSelection when selection moves from "A" to "B" mid-write.
  let docText = 'AB';
  let selectedRange = 'A';
  let selectionToken = 'sel-0-1';
  let resolveWrite;
  const cutPromise = executeClipboardAction({
    action: 'cut',
    getSelectedText: () => selectedRange,
    getSelectionToken: () => selectionToken,
    deleteSelection: () => {
      docText = docText.replace(selectedRange, '');
    },
    isSecureContext: true,
    clipboard: {
      writeText: () =>
        new Promise(r => {
          resolveWrite = r;
        }),
    },
  });
  selectedRange = 'B';
  selectionToken = 'sel-1-2';
  resolveWrite();
  const cutRes = await cutPromise;
  assert.equal(cutRes.ok, false);
  assert.equal(cutRes.reason, 'selection-changed-during-cut');
  assert.equal(docText, 'AB');

  // 3. Sandwiched bare side-effect import before semicolon is caught by verifyZeroThirdPartyJs.
  const tmp = mkdtempSync(join(tmpdir(), 'affine-zero-js-semi-'));
  try {
    const fakeWeb = join(tmp, 'web');
    mkdirSync(join(fakeWeb, 'src'), { recursive: true });
    writeFileSync(
      join(fakeWeb, 'src/sandwich.js'),
      "import 'evil-polyfill';\nimport { ok } from './ok.js';\nexport const v = ok;\n"
    );
    writeFileSync(
      join(fakeWeb, 'index.html'),
      '<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="script-src \'self\' \'wasm-unsafe-eval\'" /></head><body><canvas id="app-canvas"></canvas><textarea id="ime"></textarea><div id="safe-area-probe" aria-hidden="true"></div><div id="embed-layer"></div></body></html>'
    );
    const report = verifyZeroThirdPartyJs({ webRoot: fakeWeb, hostsRoot: tmp });
    assert.equal(report.ok, false);
    assert.ok(report.violations.some(v => v.includes('evil-polyfill')));
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }

  // 4. WebGPU first frame followed by setScene presents a second frame and returns true.
  let submitCount = 0;
  let copyCalls = 0;
  const webGpuCanvas = {
    id: 'app-canvas',
    width: 390,
    height: 844,
    getContext(kind) {
      if (kind === 'webgpu') {
        return {
          configure() {},
          getCurrentTexture: () => ({ createView: () => ({}) }),
        };
      }
      return null;
    },
    addEventListener() {},
    removeEventListener() {},
  };
  const fakeGpuNav = {
    gpu: {
      getPreferredCanvasFormat: () => 'bgra8unorm',
      requestAdapter: async () => ({
        requestDevice: async () => ({
          lost: new Promise(() => {}),
          createCommandEncoder: () => ({
            beginRenderPass: () => ({ end() {} }),
            finish: () => ({}),
          }),
          queue: {
            copyExternalImageToTexture: () => {
              copyCalls += 1;
            },
            submit: () => {
              submitCount += 1;
            },
          },
        }),
      }),
    },
  };
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const manifestJson = indexHtml
    .match(
      /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
    .trim();
  const fakeDoc = {
    createElement: tag =>
      tag === 'canvas'
        ? {
            width: 390,
            height: 844,
            getContext: kind =>
              kind === '2d'
                ? new Proxy(
                    {},
                    {
                      get: () => () => {},
                      set: () => true,
                    }
                  )
                : null,
          }
        : {},
    getElementById(id) {
      if (id === 'affine-build-manifest') return { textContent: manifestJson };
      if (id === 'app-canvas') return webGpuCanvas;
      if (id === 'ime') return { readOnly: false };
      if (id === 'boot') return { dataset: {}, remove() {} };
      return null;
    },
    querySelectorAll: () => [],
  };
  const origNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const origDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
  Object.defineProperty(globalThis, 'navigator', {
    value: fakeGpuNav,
    configurable: true,
  });
  Object.defineProperty(globalThis, 'document', {
    value: fakeDoc,
    configurable: true,
  });
  try {
    const fakeWin = {
      navigator: fakeGpuNav,
      location: { href: 'https://app.affine.pro/', assign() {} },
    };
    const handle = await bootWebHost({
      win: fakeWin,
      doc: fakeDoc,
      importModule: async () => {
        globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
        try {
          await import('../src/default-app-entry.js?webgpu-scene=1');
        } finally {
          delete globalThis.__AFFINE_WEB_HOST__;
        }
      },
    });
    assert.equal(submitCount, 1);
    const presented = handle.selectionOverlay.setScene({
      paint(ctx) {
        ctx.fillRect(0, 0, 10, 10);
      },
      selection: {
        viewport: { width: 390, height: 844 },
        rects: [{ x: 20, y: 100, width: 100, height: 24 }],
        caretStart: { x: 20, y: 100, height: 24 },
        caretEnd: { x: 120, y: 100, height: 24 },
      },
    });
    assert.equal(presented, true);
    assert.equal(submitCount, 2);
    assert.ok(copyCalls >= 1);
    handle.dispose();
  } finally {
    if (origNav) Object.defineProperty(globalThis, 'navigator', origNav);
    else delete globalThis.navigator;
    if (origDoc) Object.defineProperty(globalThis, 'document', origDoc);
    else delete globalThis.document;
  }
});

void test('cut requires non-null selection token, concurrent PDF dedup survives first-caller transfer, and setScene rejects clear-only presentation', async () => {
  // 1. Duplicate-text "A·A" cut without getSelectionToken (or null token) refuses deletion.
  let dupDoc = 'A·A';
  let writeCalled = 0;
  const noTokenCut = await executeClipboardAction({
    action: 'cut',
    getSelectedText: () => 'A',
    deleteSelection: () => {
      dupDoc = 'A·';
    },
    isSecureContext: true,
    clipboard: {
      writeText: async () => {
        writeCalled += 1;
      },
    },
  });
  assert.equal(noTokenCut.ok, false);
  assert.equal(noTokenCut.reason, 'missing-selection-token');
  assert.equal(writeCalled, 0);
  assert.equal(dupDoc, 'A·A');

  // Moving selection between two identical "A" occurrences mid-write aborts deletion.
  let token = 'range:0-1';
  let resolveDupWrite;
  const movedIdenticalCut = executeClipboardAction({
    action: 'cut',
    getSelectedText: () => 'A',
    getSelectionToken: () => token,
    deleteSelection: () => {
      dupDoc = 'A·';
    },
    isSecureContext: true,
    clipboard: {
      writeText: () =>
        new Promise(r => {
          resolveDupWrite = r;
        }),
    },
  });
  token = 'range:2-3';
  resolveDupWrite();
  const movedRes = await movedIdenticalCut;
  assert.equal(movedRes.ok, false);
  assert.equal(movedRes.reason, 'selection-changed-during-cut');
  assert.equal(dupDoc, 'A·A');

  // 2. Concurrent PDF dedup: caller A transfers immediately in .then before caller B slices (cacheable & uncacheable).
  for (const maxCacheBytes of [1024, 1]) {
    let rpcCount = 0;
    /** @type {((ev: { data: any }) => void)[]} */
    const listeners = [];
    let lastMsgId = 0;
    const client = createPdfPreviewClient({
      workerLoader: {
        loadWorker: () => ({
          postMessage(msg) {
            rpcCount += 1;
            lastMsgId = msg.id;
          },
          addEventListener(type, fn) {
            if (type === 'message') listeners.push(fn);
          },
          removeEventListener() {},
          terminate() {},
        }),
      },
      maxCacheBytes,
    });
    const pdfBytes = new Uint8Array(8);
    // Caller A registers transfer .then BEFORE caller B requests the same page.
    const callerA = client
      .renderPage({ docKey: 'doc-t', pdfBytes, pageIndex: 0, scale: 1 })
      .then(res => {
        const transferred = structuredClone(res.rgba, {
          transfer: [res.rgba.buffer],
        });
        return transferred.byteLength;
      });
    const callerB = client
      .renderPage({ docKey: 'doc-t', pdfBytes, pageIndex: 0, scale: 1 })
      .then(res => res.rgba.byteLength);

    const rgba = new Uint8Array([10, 20, 30, 40]);
    for (const fn of listeners) {
      fn({
        data: {
          id: lastMsgId,
          ok: true,
          result: { pageCount: 1, widthPx: 1, heightPx: 1, rgba },
        },
      });
    }
    const [lenA, lenB] = await Promise.all([callerA, callerB]);
    // One open and one shared render.
    assert.equal(rpcCount, 2);
    assert.equal(lenA, 4);
    assert.equal(lenB, 4);
    client.dispose();
  }

  // 3. WebGPU without copyExternalImageToTexture falls back to replacement canvas; offscreen missing 2D returns false.
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const manifestJson = indexHtml
    .match(
      /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
    .trim();

  for (const mode of [
    'webgpu-no-copy-draws-on-replacement',
    'offscreen-no-2d',
  ]) {
    let replacedWith = null;
    let replacementDrawImages = 0;
    let clearOnlySubmits = 0;
    const gpuCanvas = {
      id: 'app-canvas',
      width: 390,
      height: 844,
      replaceWith(next) {
        replacedWith = next;
      },
      getContext(kind) {
        if (kind === 'webgpu') {
          return {
            configure() {},
            getCurrentTexture: () => ({ createView: () => ({}) }),
          };
        }
        return null;
      },
      addEventListener() {},
      removeEventListener() {},
    };
    const fakeGpuNav = {
      gpu: {
        getPreferredCanvasFormat: () => 'bgra8unorm',
        requestAdapter: async () => ({
          requestDevice: async () => ({
            lost: new Promise(() => {}),
            createCommandEncoder: () => ({
              beginRenderPass: () => ({ end() {} }),
              finish: () => ({}),
            }),
            queue: {
              // Intentionally omit copyExternalImageToTexture.
              submit: () => {
                clearOnlySubmits += 1;
              },
            },
          }),
        }),
      },
    };
    const fakeDoc = {
      createElement(tag) {
        if (tag !== 'canvas') return {};
        return {
          id: '',
          width: 390,
          height: 844,
          setAttribute() {},
          addEventListener() {},
          removeEventListener() {},
          getContext(kind) {
            if (this.id === 'app-canvas') {
              if (kind === '2d') {
                return {
                  clearRect() {},
                  drawImage() {
                    replacementDrawImages += 1;
                  },
                };
              }
              return null;
            }
            if (kind === '2d') {
              if (mode === 'offscreen-no-2d') return null;
              return new Proxy({}, { get: () => () => {}, set: () => true });
            }
            return null;
          },
        };
      },
      getElementById(id) {
        if (id === 'affine-build-manifest')
          return { textContent: manifestJson };
        if (id === 'app-canvas') return gpuCanvas;
        if (id === 'ime') return { readOnly: false };
        if (id === 'boot') return { dataset: {}, remove() {} };
        return null;
      },
      querySelectorAll: () => [],
    };
    const origNav = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
    const origDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
    const origOffscreen = Object.getOwnPropertyDescriptor(
      globalThis,
      'OffscreenCanvas'
    );
    Object.defineProperty(globalThis, 'navigator', {
      value: fakeGpuNav,
      configurable: true,
    });
    Object.defineProperty(globalThis, 'document', {
      value: fakeDoc,
      configurable: true,
    });
    Object.defineProperty(globalThis, 'OffscreenCanvas', {
      value: undefined,
      configurable: true,
    });
    try {
      const fakeWin = {
        navigator: fakeGpuNav,
        location: { href: 'https://app.affine.pro/', assign() {} },
      };
      const handle = await bootWebHost({
        win: fakeWin,
        doc: fakeDoc,
        importModule: async () => {
          globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
          try {
            await import(`../src/default-app-entry.js?scene-mode=${mode}`);
          } finally {
            delete globalThis.__AFFINE_WEB_HOST__;
          }
        },
      });
      assert.equal(clearOnlySubmits, 1);
      const presented = handle.selectionOverlay.setScene({
        paint(ctx) {
          ctx.fillRect(0, 0, 10, 10);
        },
        selection: {
          viewport: { width: 390, height: 844 },
          rects: [{ x: 20, y: 100, width: 100, height: 24 }],
          caretStart: { x: 20, y: 100, height: 24 },
          caretEnd: { x: 120, y: 100, height: 24 },
        },
      });
      if (mode === 'webgpu-no-copy-draws-on-replacement') {
        assert.equal(presented, true);
        assert.ok(replacedWith);
        assert.equal(replacementDrawImages, 1);
        assert.equal(clearOnlySubmits, 1);
      } else {
        assert.equal(presented, false);
        assert.equal(handle.selectionOverlay.getLayout(), null);
        assert.equal(clearOnlySubmits, 1);
      }
      handle.dispose();
    } finally {
      if (origNav) Object.defineProperty(globalThis, 'navigator', origNav);
      else delete globalThis.navigator;
      if (origDoc) Object.defineProperty(globalThis, 'document', origDoc);
      else delete globalThis.document;
      if (origOffscreen) {
        Object.defineProperty(globalThis, 'OffscreenCanvas', origOffscreen);
      } else {
        delete globalThis.OffscreenCanvas;
      }
    }
  }
});

void test('production overlay Cut rejects missing logical token and isolates scene close or replacement during async clipboard write', async () => {
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  const manifestJson = indexHtml
    .match(
      /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
    .trim();

  const listeners = new Map();
  const appCanvas = {
    id: 'app-canvas',
    width: 390,
    height: 844,
    getBoundingClientRect: () => ({
      left: 0,
      top: 0,
      width: 390,
      height: 844,
    }),
    getContext(kind) {
      if (kind === '2d') {
        return new Proxy({}, { get: () => () => {}, set: () => true });
      }
      return null;
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      listeners.get(type)?.delete(fn);
    },
  };
  const fakeDoc = {
    createElement(tag) {
      if (tag !== 'canvas') return {};
      return {
        id: '',
        width: 390,
        height: 844,
        getContext(kind) {
          if (kind === '2d') {
            return new Proxy({}, { get: () => () => {}, set: () => true });
          }
          if (kind === 'webgl2') {
            return { getParameter: () => 'WebGL2', getExtension: () => null };
          }
          return null;
        },
      };
    },
    getElementById(id) {
      if (id === 'affine-build-manifest') return { textContent: manifestJson };
      if (id === 'app-canvas') return appCanvas;
      if (id === 'ime') return { readOnly: false };
      if (id === 'boot') return { dataset: {}, remove() {} };
      return null;
    },
    querySelectorAll: () => [],
  };
  const origDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
  const origOffscreen = Object.getOwnPropertyDescriptor(
    globalThis,
    'OffscreenCanvas'
  );
  Object.defineProperty(globalThis, 'document', {
    value: fakeDoc,
    configurable: true,
  });
  Object.defineProperty(globalThis, 'OffscreenCanvas', {
    value: undefined,
    configurable: true,
  });

  const dispatchPointer = (type, x, y) => {
    for (const fn of listeners.get(type) || []) {
      fn({ clientX: x, clientY: y, preventDefault() {} });
    }
  };
  const flushMicrotasks = async () => {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve();
    }
  };

  try {
    const fakeWin = {
      navigator: { clipboard: {} },
      location: { href: 'https://app.affine.pro/', assign() {} },
    };
    const handle = await bootWebHost({
      win: fakeWin,
      doc: fakeDoc,
      importModule: async () => {
        globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
        try {
          await import('../src/default-app-entry.js?scene-mode=overlay-cut');
        } finally {
          delete globalThis.__AFFINE_WEB_HOST__;
        }
      },
    });

    const viewportSelection = {
      viewport: { width: 390, height: 844 },
      rects: [{ x: 24, y: 214, width: 120, height: 28 }],
      caretStart: { x: 24, y: 214, height: 28 },
      caretEnd: { x: 144, y: 214, height: 28 },
    };

    const tapCut = () => {
      const layout = handle.selectionOverlay.getLayout();
      const cutBtn = layout.menu.items.find(b => b.id === 'cut');
      assert.ok(cutBtn, 'cut button must exist in overlay layout');
      const cx = cutBtn.x + cutBtn.width / 2;
      const cy = cutBtn.y + cutBtn.height / 2;
      dispatchPointer('pointerdown', cx, cy);
      dispatchPointer('pointerup', cx, cy);
    };

    // 1a. Missing logical getSelectionToken on "A\nA" rejects Cut before clipboard write.
    let docText = 'A\nA';
    let writeCalls = 0;
    const missingTokenResults = [];
    handle.selectionOverlay.setScene({
      selection: viewportSelection,
      callbacks: {
        getSelectedText: () => docText.slice(0, 1),
        deleteSelection: () => {
          docText = docText.slice(1);
        },
        onActionResult: res => missingTokenResults.push(res),
        isSecureContext: true,
        clipboard: {
          writeText: async () => {
            writeCalls += 1;
          },
        },
      },
    });
    tapCut();
    await flushMicrotasks();
    assert.equal(missingTokenResults.length, 1);
    assert.equal(missingTokenResults[0].ok, false);
    assert.equal(missingTokenResults[0].reason, 'missing-selection-token');
    assert.equal(writeCalls, 0);
    assert.equal(docText, 'A\nA');

    // 1b. Logical range token aborts Cut when scrolled to line 2 "A" at identical viewport coordinates.
    let activeRange = { line: 1, start: 0, end: 1 };
    let resolveWrite;
    const movedResults = [];
    handle.selectionOverlay.setScene({
      selection: viewportSelection,
      callbacks: {
        getSelectedText: () =>
          docText.slice(activeRange.start, activeRange.end),
        getSelectionToken: () =>
          `line:${activeRange.line}:${activeRange.start}-${activeRange.end}`,
        deleteSelection: () => {
          docText =
            docText.slice(0, activeRange.start) +
            docText.slice(activeRange.end);
        },
        onActionResult: res => movedResults.push(res),
        isSecureContext: true,
        clipboard: {
          writeText: () =>
            new Promise(resolve => {
              resolveWrite = resolve;
            }),
        },
      },
    });
    tapCut();
    activeRange = { line: 2, start: 2, end: 3 };
    resolveWrite();
    await flushMicrotasks();
    assert.equal(movedResults.length, 1);
    assert.equal(movedResults[0].ok, false);
    assert.equal(movedResults[0].reason, 'selection-changed-during-cut');
    assert.equal(docText, 'A\nA');

    // 2a. Closing the scene with setScene({}) during async clipboard write does not throw or mutate text.
    let closeDeleted = 0;
    const closeResults = [];
    let resolveCloseWrite;
    handle.selectionOverlay.setScene({
      selection: viewportSelection,
      callbacks: {
        getSelectedText: () => 'A',
        getSelectionToken: () => 'line:1:0-1',
        deleteSelection: () => {
          closeDeleted += 1;
        },
        onActionResult: res => closeResults.push(res),
        isSecureContext: true,
        clipboard: {
          writeText: () =>
            new Promise(resolve => {
              resolveCloseWrite = resolve;
            }),
        },
      },
    });
    tapCut();
    handle.selectionOverlay.setScene({});
    resolveCloseWrite();
    await flushMicrotasks();
    assert.equal(closeDeleted, 0);
    assert.equal(closeResults.length, 0);
    assert.equal(docText, 'A\nA');

    // 2b. Replacing the scene during async clipboard write delivers 0 stale results or deletes to new callbacks.
    let oldDeleted = 0;
    let newDeleted = 0;
    const oldResults = [];
    const newResults = [];
    let resolveReplaceWrite;
    handle.selectionOverlay.setScene({
      selection: viewportSelection,
      callbacks: {
        getSelectedText: () => 'A',
        getSelectionToken: () => 'scene-old:0-1',
        deleteSelection: () => {
          oldDeleted += 1;
        },
        onActionResult: res => oldResults.push(res),
        isSecureContext: true,
        clipboard: {
          writeText: () =>
            new Promise(resolve => {
              resolveReplaceWrite = resolve;
            }),
        },
      },
    });
    tapCut();
    handle.selectionOverlay.setScene({
      selection: viewportSelection,
      callbacks: {
        getSelectedText: () => 'B',
        getSelectionToken: () => 'scene-new:0-1',
        deleteSelection: () => {
          newDeleted += 1;
        },
        onActionResult: res => newResults.push(res),
        isSecureContext: true,
        clipboard: { writeText: async () => {} },
      },
    });
    resolveReplaceWrite();
    await flushMicrotasks();
    assert.equal(oldDeleted, 0);
    assert.equal(newDeleted, 0);
    assert.equal(oldResults.length, 0);
    assert.equal(newResults.length, 0);
    assert.equal(docText, 'A\nA');

    handle.dispose();
  } finally {
    if (origDoc) Object.defineProperty(globalThis, 'document', origDoc);
    else delete globalThis.document;
    if (origOffscreen) {
      Object.defineProperty(globalThis, 'OffscreenCanvas', origOffscreen);
    } else {
      delete globalThis.OffscreenCanvas;
    }
  }
});

void test('selection overlay localizes BCP-47 tags, preserves 44px button floors, and mirrors RTL layout and hit testing', async () => {
  const baseInput = {
    viewport: { width: 390, height: 844, safeArea: { top: 44, bottom: 34 } },
    rects: [{ x: 32, y: 220, width: 300, height: 26 }],
    caretStart: { x: 32, y: 220, height: 26, dir: 'ltr' },
    caretEnd: { x: 332, y: 220, height: 26, dir: 'ltr' },
  };

  // 1. BCP-47 language, script, and region subtags ignore -u-/-x- extensions.
  for (const [tag, expected] of [
    ['zh-TW', 'zh-hant'],
    ['zh-TW-u-nu-latn', 'zh-hant'],
    ['zh-HK-u-ca-chinese', 'zh-hant'],
    ['zh-MO-x-custom', 'zh-hant'],
    ['zh-Hant-CN-u-nu-hanidec', 'zh-hant'],
    ['zh-Hans-TW', 'zh-hans'],
    ['zh-CN-u-nu-latn', 'zh-hans'],
    ['ZH_cn', 'zh-hans'],
    ['ar-EG-u-nu-arab', 'ar'],
    ['fr-FR', 'en'],
  ]) {
    assert.equal(
      resolveSelectionLocale(tag),
      expected,
      `BCP-47 tag ${tag} resolved unexpectedly`
    );
  }

  // 2. zh-Hans labels and widths stay within viewport with >= 44px touch targets.
  const zhLayout = computeSelectionOverlayLayout({
    ...baseInput,
    locale: 'zh-Hans',
    dir: 'ltr',
  });
  assert.equal(zhLayout.menu.locale, 'zh-hans');
  assert.equal(zhLayout.menu.dir, 'ltr');
  assert.deepEqual(
    zhLayout.menu.items.map(item => [item.id, item.label]),
    [
      ['copy', '复制'],
      ['cut', '剪切'],
      ['paste', '粘贴'],
      ['select-all', '全选'],
    ]
  );
  for (let i = 0; i < zhLayout.menu.items.length; i += 1) {
    const item = zhLayout.menu.items[i];
    assert.ok(
      item.width >= 44,
      `zh-Hans item ${item.id} width ${item.width} < 44`
    );
    if (i > 0) {
      assert.ok(
        item.x > zhLayout.menu.items[i - 1].x,
        'LTR menu items must increase left-to-right'
      );
    }
  }
  assert.ok(zhLayout.menu.x >= 12);
  assert.ok(zhLayout.menu.x + zhLayout.menu.width <= 390 - 12);

  // 3. zh-Hant with Unicode extension and custom labels override work cleanly.
  const zhHantLayout = computeSelectionOverlayLayout({
    ...baseInput,
    locale: 'zh-TW-u-nu-latn',
    labels: { copy: '拷貝' },
  });
  assert.equal(zhHantLayout.menu.locale, 'zh-hant');
  assert.deepEqual(
    zhHantLayout.menu.items.map(item => item.label),
    ['拷貝', '剪下', '貼上', '全選']
  );

  // 4. Arabic infers RTL direction when dir is omitted, and mirrors button x coordinates right-to-left.
  const arMeasure = label => label.length * 9;
  const arLayout = computeSelectionOverlayLayout({
    ...baseInput,
    locale: 'ar',
    measureText: arMeasure,
  });
  assert.equal(arLayout.menu.locale, 'ar');
  assert.equal(arLayout.menu.dir, 'rtl');
  assert.deepEqual(
    arLayout.menu.items.map(item => [item.id, item.label]),
    [
      ['copy', 'نسخ'],
      ['cut', 'قص'],
      ['paste', 'لصق'],
      ['select-all', 'تحديد الكل'],
    ]
  );
  const selectAllAr = arLayout.menu.items.find(
    item => item.id === 'select-all'
  );
  assert.ok(selectAllAr);
  assert.ok(
    selectAllAr.width >= arMeasure('تحديد الكل'),
    'Arabic Select All button width must fit measured text without clipping'
  );
  for (let i = 1; i < arLayout.menu.items.length; i += 1) {
    assert.ok(
      arLayout.menu.items[i].x < arLayout.menu.items[i - 1].x,
      'RTL menu items must strictly decrease right-to-left'
    );
  }
  assert.ok(arLayout.menu.x >= 12);
  assert.ok(arLayout.menu.x + arLayout.menu.width <= 390 - 12);

  // 5. Long sibling label on a 320px viewport preserves >= 44px floor on all 4 buttons in LTR and RTL,
  //    and drawn text centers, dividers, and hit rects match layout items 1:1.
  for (const dir of /** @type {const} */ (['ltr', 'rtl'])) {
    const drawnTexts = [];
    const drawnLines = [];
    const mockCtx = {
      font: '',
      textAlign: '',
      textBaseline: '',
      direction: 'ltr',
      fillStyle: '',
      strokeStyle: '',
      lineWidth: 1,
      save() {},
      restore() {},
      beginPath() {},
      closePath() {},
      moveTo(x, y) {
        this._mx = x;
        this._my = y;
      },
      lineTo(x, y) {
        drawnLines.push({ x1: this._mx, y1: this._my, x2: x, y2: y });
      },
      arc() {},
      arcTo() {},
      quadraticCurveTo() {},
      fill() {},
      stroke() {},
      fillRect() {},
      fillText(text, x, y, maxWidth) {
        drawnTexts.push({ text, x, y, maxWidth });
      },
    };
    const narrowCtrl = createSelectionOverlayController({
      getInput: () => ({
        viewport: { width: 320, height: 568 },
        edgeMargin: 12,
        rects: [{ x: 24, y: 180, width: 200, height: 24 }],
        caretStart: { x: 24, y: 180, height: 24, dir },
        caretEnd: { x: 224, y: 180, height: 24, dir },
        labels: { 'select-all': 'Select all text in this document' },
        measureText: s => 8 * s.length,
      }),
      locale: 'en',
      dir,
    });
    const narrowLayout = narrowCtrl.getLayout();
    assert.ok(narrowLayout);
    assert.equal(narrowLayout.menu.width, 296);
    drawSelectionOverlay(mockCtx, narrowLayout);
    assert.equal(mockCtx.font, SELECTION_MENU_FONT);
    assert.equal(drawnTexts.length, 4);
    for (let i = 0; i < narrowLayout.menu.items.length; i += 1) {
      const item = narrowLayout.menu.items[i];
      assert.ok(
        item.width >= 44,
        `${dir} item ${item.id} width ${item.width} fell below 44px`
      );
      assert.ok(Math.abs(drawnTexts[i].x - (item.x + item.width / 2)) < 1e-6);
      for (const probeX of [
        item.x + 1,
        item.x + item.width / 2,
        item.x + item.width - 1,
      ]) {
        assert.deepEqual(
          narrowCtrl.hitTest(probeX, item.y + item.height / 2),
          { kind: 'menu', action: item.id },
          `${dir} hitTest mismatch for ${item.id} at x=${probeX}`
        );
      }
      if (i < narrowLayout.menu.items.length - 1) {
        const expectedDividerX = dir === 'rtl' ? item.x : item.x + item.width;
        assert.ok(
          drawnLines.some(
            seg =>
              seg.y1 === item.y + 9 &&
              Math.abs(seg.x1 - expectedDividerX) < 1e-6
          ),
          `${dir} divider missing at x=${expectedDividerX}`
        );
      }
    }
  }

  // 6. index.html declares lang="en" for WCAG 3.1.1 boot announcements, while production
  //    default-app-entry forwards preferred browser locale to the selection menu.
  const indexHtml = readFileSync(join(WEB_ROOT, 'index.html'), 'utf8');
  assert.ok(
    indexHtml.includes('<html lang="en">'),
    'index.html must declare lang="en" for English boot skeleton accessibility'
  );
  {
    let activeBrowserLang = 'zh-TW-u-nu-latn';
    const fakeCanvas = {
      id: 'app-canvas',
      width: 390,
      height: 844,
      clientWidth: 390,
      clientHeight: 844,
      style: {},
      addEventListener() {},
      removeEventListener() {},
      getBoundingClientRect: () => ({
        left: 0,
        top: 0,
        width: 390,
        height: 844,
      }),
      getContext(kind) {
        if (kind !== '2d') {
          return null;
        }
        return new Proxy(
          {},
          {
            get: (_t, prop) =>
              prop === 'measureText'
                ? s => ({ width: s.length * 8 })
                : () => {},
            set: () => true,
          }
        );
      },
    };
    const manifestJson = indexHtml
      .match(
        /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
      )[1]
      .trim();
    const fakeDoc = {
      documentElement: { lang: 'en', dir: '' },
      getElementById(id) {
        if (id === 'affine-build-manifest') {
          return { textContent: manifestJson };
        }
        if (id === 'app-canvas') return fakeCanvas;
        if (id === 'ime')
          return { readOnly: false, style: {}, addEventListener() {} };
        if (id === 'boot') return { dataset: {}, remove() {} };
        return null;
      },
      querySelectorAll: () => [],
      createElement(tag) {
        if (tag !== 'canvas') return {};
        return {
          id: '',
          width: 390,
          height: 844,
          style: {},
          getContext(kind) {
            if (kind === '2d') {
              return fakeCanvas.getContext('2d');
            }
            if (kind === 'webgl2') {
              return { getParameter: () => 'WebGL2', getExtension: () => null };
            }
            return null;
          },
        };
      },
      addEventListener() {},
      removeEventListener() {},
    };
    const origDoc = Object.getOwnPropertyDescriptor(globalThis, 'document');
    const origOffscreen = Object.getOwnPropertyDescriptor(
      globalThis,
      'OffscreenCanvas'
    );
    Object.defineProperty(globalThis, 'document', {
      value: fakeDoc,
      configurable: true,
    });
    Object.defineProperty(globalThis, 'OffscreenCanvas', {
      value: undefined,
      configurable: true,
    });
    try {
      const fakeWin = {
        navigator: {
          get language() {
            return activeBrowserLang;
          },
          clipboard: {},
        },
        location: { href: 'https://app.affine.pro/', assign() {} },
      };
      const handle = await bootWebHost({
        win: fakeWin,
        doc: fakeDoc,
        importModule: async () => {
          globalThis.__AFFINE_WEB_HOST__ = fakeWin.__AFFINE_WEB_HOST__;
          try {
            await import('../src/default-app-entry.js?scene-mode=overlay-wcag-lang');
          } finally {
            delete globalThis.__AFFINE_WEB_HOST__;
          }
        },
      });
      assert.equal(fakeDoc.documentElement.lang, 'en');

      handle.selectionOverlay.setScene({ selection: baseInput });
      const twMenu = handle.selectionOverlay.getLayout().menu;
      assert.equal(twMenu.locale, 'zh-hant');
      assert.equal(twMenu.dir, 'ltr');
      assert.equal(twMenu.items[0].label, '複製');

      activeBrowserLang = 'ar';
      handle.selectionOverlay.setScene({ selection: baseInput });
      const arMenu = handle.selectionOverlay.getLayout().menu;
      assert.equal(arMenu.locale, 'ar');
      assert.equal(arMenu.dir, 'rtl');
      assert.equal(arMenu.items[0].id, 'copy');
      assert.equal(arMenu.items[0].label, 'نسخ');
      assert.ok(
        arMenu.items[0].x > arMenu.items[3].x,
        'Arabic copy button must sit at the rightmost x coordinate'
      );

      activeBrowserLang = 'he';
      handle.selectionOverlay.setScene({ selection: baseInput });
      const heMenu = handle.selectionOverlay.getLayout().menu;
      assert.equal(heMenu.locale, 'en');
      assert.equal(heMenu.dir, 'ltr');

      handle.dispose();

      // 6b. Existing 0.27.5 GlobalCache ('global-cache:i18n_lng' JSON string) is decoded,
      //     'system' falls back to browser language, and explicit scene locale still wins.
      const storageEntries = new Map([
        ['global-cache:i18n_lng', JSON.stringify('ar')],
      ]);
      activeBrowserLang = 'en-US';
      const storageWin = {
        localStorage: {
          getItem: k => (storageEntries.has(k) ? storageEntries.get(k) : null),
          setItem: (k, v) => {
            storageEntries.set(k, String(v));
          },
          removeItem: k => {
            storageEntries.delete(k);
          },
        },
        navigator: {
          get language() {
            return activeBrowserLang;
          },
          clipboard: {},
        },
        location: { href: 'https://app.affine.pro/', assign() {} },
      };
      const storageHandle = await bootWebHost({
        win: storageWin,
        doc: fakeDoc,
        importModule: async () => {
          globalThis.__AFFINE_WEB_HOST__ = storageWin.__AFFINE_WEB_HOST__;
          try {
            await import('../src/default-app-entry.js?scene-mode=overlay-global-cache');
          } finally {
            delete globalThis.__AFFINE_WEB_HOST__;
          }
        },
      });
      storageHandle.selectionOverlay.setScene({ selection: baseInput });
      const persistedAr = storageHandle.selectionOverlay.getLayout().menu;
      assert.equal(persistedAr.locale, 'ar');
      assert.equal(persistedAr.dir, 'rtl');
      assert.equal(persistedAr.items[0].label, 'نسخ');

      storageHandle.selectionOverlay.setScene({
        selection: { ...baseInput, locale: 'zh-Hans' },
      });
      const explicitWins = storageHandle.selectionOverlay.getLayout().menu;
      assert.equal(explicitWins.locale, 'zh-hans');
      assert.equal(explicitWins.dir, 'ltr');
      assert.equal(explicitWins.items[0].label, '复制');

      storageEntries.set('global-cache:i18n_lng', JSON.stringify('system'));
      activeBrowserLang = 'zh-HK';
      storageHandle.selectionOverlay.setScene({ selection: baseInput });
      const systemFallback = storageHandle.selectionOverlay.getLayout().menu;
      assert.equal(systemFallback.locale, 'zh-hant');
      assert.equal(systemFallback.items[0].label, '複製');
      storageHandle.dispose();

      // 6c. Blocked win.localStorage getter (SecurityError) never throws on explicit or browser locale.
      activeBrowserLang = 'zh-CN';
      const blockedWin = {
        navigator: {
          get language() {
            return activeBrowserLang;
          },
          clipboard: {},
        },
        location: { href: 'https://app.affine.pro/', assign() {} },
      };
      Object.defineProperty(blockedWin, 'localStorage', {
        get() {
          const err = new Error('The operation is insecure.');
          err.name = 'SecurityError';
          throw err;
        },
      });
      const blockedHandle = await bootWebHost({
        win: blockedWin,
        doc: fakeDoc,
        importModule: async () => {
          globalThis.__AFFINE_WEB_HOST__ = blockedWin.__AFFINE_WEB_HOST__;
          try {
            await import('../src/default-app-entry.js?scene-mode=overlay-blocked-storage');
          } finally {
            delete globalThis.__AFFINE_WEB_HOST__;
          }
        },
      });
      blockedHandle.selectionOverlay.setScene({ selection: baseInput });
      const blockedBrowserMenu =
        blockedHandle.selectionOverlay.getLayout().menu;
      assert.equal(blockedBrowserMenu.locale, 'zh-hans');
      assert.equal(blockedBrowserMenu.items[0].label, '复制');

      blockedHandle.selectionOverlay.setScene({
        selection: { ...baseInput, locale: 'ar' },
      });
      const blockedExplicitMenu =
        blockedHandle.selectionOverlay.getLayout().menu;
      assert.equal(blockedExplicitMenu.locale, 'ar');
      assert.equal(blockedExplicitMenu.dir, 'rtl');
      assert.equal(blockedExplicitMenu.items[0].label, 'نسخ');
      assert.throws(() => blockedHandle.setLocalWorkspaceIds(['ws-blocked']), {
        name: 'SecurityError',
      });
      assert.throws(() => blockedHandle.setWebPreference('language', 'ar'), {
        name: 'SecurityError',
      });
      blockedHandle.dispose();

      // 6d. QuotaExceededError on workspace/preference writes propagates to caller
      //     with zero broadcasts and unchanged persisted value, then succeeds on retry.
      const quotaEntries = new Map([
        ['affine-local-workspace', JSON.stringify(['A'])],
        ['language', 'ar'],
      ]);
      let failWrites = true;
      const broadcasts = [];
      class FakeBroadcastChannel {
        postMessage(msg) {
          broadcasts.push(msg);
        }
        addEventListener() {}
        removeEventListener() {}
        close() {}
      }
      const quotaWin = {
        BroadcastChannel: FakeBroadcastChannel,
        localStorage: {
          getItem: k => (quotaEntries.has(k) ? quotaEntries.get(k) : null),
          setItem: (k, v) => {
            if (failWrites) {
              const err = new Error('Storage quota exceeded');
              err.name = 'QuotaExceededError';
              throw err;
            }
            quotaEntries.set(k, String(v));
          },
          removeItem: k => {
            if (failWrites) {
              const err = new Error('Storage quota exceeded');
              err.name = 'QuotaExceededError';
              throw err;
            }
            quotaEntries.delete(k);
          },
        },
        navigator: { language: 'en-US', clipboard: {} },
        location: { href: 'https://app.affine.pro/', assign() {} },
      };
      const quotaHandle = await bootWebHost({
        win: quotaWin,
        doc: fakeDoc,
        importModule: async () => {},
      });
      assert.throws(() => quotaHandle.setLocalWorkspaceIds([], 'A'), {
        name: 'QuotaExceededError',
      });
      assert.equal(broadcasts.length, 0);
      assert.deepEqual(quotaHandle.getLocalWorkspaceIds(), ['A']);

      assert.throws(() => quotaHandle.setLocalWorkspaceIds(['A', 'B'], 'B'), {
        name: 'QuotaExceededError',
      });
      assert.equal(broadcasts.length, 0);
      assert.deepEqual(quotaHandle.getLocalWorkspaceIds(), ['A']);

      assert.throws(() => quotaHandle.setWebPreference('language', 'zh-Hant'), {
        name: 'QuotaExceededError',
      });
      assert.equal(quotaHandle.getWebPreference('language'), 'ar');

      failWrites = false;
      assert.deepEqual(quotaHandle.setLocalWorkspaceIds(['A', 'B'], 'B'), [
        'A',
        'B',
      ]);
      assert.deepEqual(quotaHandle.getLocalWorkspaceIds(), ['A', 'B']);
      assert.deepEqual(broadcasts, ['B']);
      quotaHandle.setWebPreference('language', 'zh-Hant');
      assert.equal(quotaHandle.getWebPreference('language'), 'zh-Hant');
      quotaHandle.dispose();
    } finally {
      if (origDoc) Object.defineProperty(globalThis, 'document', origDoc);
      else delete globalThis.document;
      if (origOffscreen) {
        Object.defineProperty(globalThis, 'OffscreenCanvas', origOffscreen);
      } else {
        delete globalThis.OffscreenCanvas;
      }
    }
  }

  // 7. Controller hit-testing and pointerup dispatch match mirrored RTL button rects.
  const fired = [];
  const ctrl = createSelectionOverlayController({
    getInput: () => ({ ...baseInput, measureText: arMeasure }),
    locale: 'ar',
    onAction: action => {
      fired.push(action);
    },
  });
  const ctrlLayout = ctrl.getLayout();
  assert.ok(ctrlLayout);
  for (const item of ctrlLayout.menu.items) {
    const cx = item.x + item.width / 2;
    const cy = item.y + item.height / 2;
    assert.deepEqual(ctrl.hitTest(cx, cy), { kind: 'menu', action: item.id });
    ctrl.onPointerDown(cx, cy);
    const up = ctrl.onPointerUp(cx, cy);
    assert.equal(up.action, item.id);
    await up.actionPromise;
  }
  assert.deepEqual(fired, ['copy', 'cut', 'paste', 'select-all']);
});

void test('stage-canary-dual-shell assembles hash-locked dual shells and passes zero-third-party gate', () => {
  const tmpOut = mkdtempSync(join(tmpdir(), 'affine-stage-dual-'));
  const tmpWasm = mkdtempSync(join(tmpdir(), 'affine-wasm-dual-'));
  const tmpLegacy = mkdtempSync(join(tmpdir(), 'affine-legacy-dual-'));
  try {
    // Missing real compiled Wasm MUST fail loudly.
    assert.throws(
      () => stageCanaryDualShell({ outDir: tmpOut }),
      /Missing real compiled/
    );

    writeWasmFixture(tmpWasm);
    writeFileSync(
      join(tmpLegacy, 'index.html'),
      '<!doctype html><html></html>'
    );
    writeFileSync(join(tmpLegacy, 'app.js'), 'export {};\n');
    writeFileSync(
      join(tmpLegacy, 'assets-manifest.json'),
      '{"publicPath":"/mobile-legacy/","css":[],"js":["app.js"]}\n'
    );

    // Missing --legacy-dir without allowSyntheticLegacy MUST fail closed instead of silently staging a synthetic legacy shell.
    assert.throws(
      () => stageCanaryDualShell({ outDir: tmpOut, wasmDir: tmpWasm }),
      /Missing required --legacy-dir/
    );

    const cli = {
      'wasm-dir': tmpWasm,
      'yjs-bundle': join(tmpLegacy, 'app.js'),
    };
    for (const dir of [tmpWasm, join(tmpWasm, 'absent')]) {
      assert.throws(
        () => stageVerificationBundle({ ...cli, 'legacy-dir': dir }, tmpOut),
        /Invalid --legacy-dir/
      );
    }
    const fixture = stageVerificationBundle(cli, tmpOut);
    assert.match(
      readFileSync(join(fixture.mobileLegacyDir, 'app.js'), 'utf8'),
      /__AFFINE_LEGACY_SHELL__/
    );
    const first = stageVerificationBundle(
      { ...cli, 'legacy-dir': tmpLegacy },
      tmpOut
    );
    const second = stageCanaryDualShell({
      outDir: tmpOut,
      wasmDir: tmpWasm,
      legacyDir: tmpLegacy,
    });
    assert.equal(
      readFileSync(join(first.mobileLegacyDir, 'app.js'), 'utf8'),
      'export {};\n'
    );
    assert.equal(first.shellBuildId, second.shellBuildId);
    assert.match(first.shellBuildId, /^[0-9a-f]{12}$/);

    const mobileHtml = readFileSync(
      join(first.mobileDir, 'index.html'),
      'utf8'
    );
    assert.ok(
      mobileHtml.includes('<script type="module" src="/mobile/src/host.js">')
    );
    const manifestMatch = mobileHtml.match(
      /<script id="affine-build-manifest" type="application\/json">([\s\S]*?)<\/script>/
    );
    assert.ok(manifestMatch);
    const manifest = JSON.parse(manifestMatch[1]);
    assert.equal(manifest.shell_build_id, first.shellBuildId);
    assert.equal(manifest.assetBaseUrl, '/mobile/');
    assert.equal(manifest.appEntryJs, '/src/default-app-entry.js');
    const loader = createWorkerLoader(manifest, {
      baseUrl: 'https://app.affine.pro/workspace/ws-1/doc-1',
    });
    assert.equal(
      loader.resolveAppEntryUrl(),
      `https://app.affine.pro/mobile/src/default-app-entry.js?v=${first.shellBuildId}`
    );
    // Idempotent prefix guard: an already-prefixed path must never double-prefix /mobile/mobile/.
    const doublePrefixLoader = createWorkerLoader(
      { ...manifest, appEntryJs: '/mobile/src/default-app-entry.js' },
      { baseUrl: 'https://app.affine.pro/' }
    );
    assert.equal(
      doublePrefixLoader.resolveAppEntryUrl(),
      `https://app.affine.pro/mobile/src/default-app-entry.js?v=${first.shellBuildId}`
    );
    for (const kind of ['mermaid', 'math', 'typst', 'pdf']) {
      assert.ok(
        existsSync(
          join(
            first.mobileDir,
            'wasm',
            `${kind}-worker.${first.shellBuildId}.wasm`
          )
        )
      );
      assert.equal(
        manifest.workers[kind].wasm,
        `/wasm/${kind}-worker.${first.shellBuildId}.wasm`
      );
    }
    assert.ok(existsSync(join(first.mobileDir, 'pkg/playground.js')));
    assert.ok(existsSync(join(first.mobileDir, 'pkg/playground_bg.wasm')));
    assert.ok(existsSync(join(first.mobileLegacyDir, 'index.html')));
    assert.ok(existsSync(join(first.mobileLegacyDir, 'app.js')));
    assert.ok(existsSync(join(first.mobileLegacyDir, 'assets-manifest.json')));

    const gate = verifyZeroThirdPartyJs({ stageDir: first.mobileDir });
    assert.equal(gate.ok, true, gate.violations.join('; '));
  } finally {
    rmSync(tmpOut, { recursive: true, force: true });
    rmSync(tmpWasm, { recursive: true, force: true });
    rmSync(tmpLegacy, { recursive: true, force: true });
  }
});

void test('double WebGPU crash circuit breaker rebuilds on crash 1 and flushes before legacy redirect on crash 2', async () => {
  let nowMs = 1000;
  let flushShouldFail = true;
  const events = [];
  const markers = [];
  const navUrls = [];

  const ctrl = createGpuRecoveryController({
    getHref: () => 'https://app.affine.pro/workspace/ws-1/doc-1?shell=native',
    isOAuthCodeConsumed: () => false,
    pauseInput: () => events.push('pause'),
    resumeInput: () => events.push('resume'),
    tryRebuildWebGpu: async () => {
      events.push('rebuild-webgpu');
      return true;
    },
    flushPendingWrites: async () => {
      events.push(flushShouldFail ? 'flush-fail' : 'flush-ok');
      if (flushShouldFail) {
        throw new Error('idb-busy');
      }
      return { ok: true, pendingCount: 0 };
    },
    onFallbackMarker: (reason, url) => {
      markers.push({ reason, url });
    },
    navigate: url => {
      navUrls.push(url);
    },
    now: () => nowMs,
  });

  // Crash #1 recovers in-place via WebGPU rebuild without navigating.
  const first = await ctrl.handleWebGpuDeviceLost({ reason: 'destroyed' });
  assert.deepEqual(first, { recovered: true, mode: 'webgpu' });
  assert.equal(ctrl.getState().status, 'ready');
  assert.equal(ctrl.getState().webGpuLossCount, 1);
  assert.equal(navUrls.length, 0);
  assert.equal(markers.length, 0);

  // Crash #2 trips circuit breaker; flush failure aborts redirect and writes no marker.
  nowMs += 500;
  const secondBlocked = await ctrl.handleWebGpuDeviceLost({
    reason: 'uncapturederror',
  });
  assert.equal(secondBlocked.recovered, false);
  assert.equal(secondBlocked.navigated, false);
  assert.equal(secondBlocked.retryable, true);
  assert.equal(ctrl.getState().status, 'fallback-blocked');
  assert.equal(navUrls.length, 0);
  assert.equal(markers.length, 0);

  // Retrying after IDB recovers flushes, writes marker, and redirects to ?shell=legacy.
  flushShouldFail = false;
  const retried = await ctrl.retryFallback();
  assert.deepEqual(retried, { navigated: true });
  assert.equal(navUrls.length, 1);
  assert.equal(new URL(navUrls[0]).searchParams.get('shell'), 'legacy');
  assert.equal(markers.length, 1);
  assert.equal(markers[0].reason, 'webgpu-crash-threshold');

  // Verify flushPendingBeforeRedirect export matches flushBeforeNavigation contract.
  assert.equal(flushPendingBeforeRedirect, flushBeforeNavigation);
});

void test('sign-in safety, single-flight lock, Turnstile error recovery, step focus, session probe, and password toggle', async () => {
  // Synchronous submit preventDefault BEFORE slow/throwing captcha + safe storage getter.
  const makeEl = (id, extra = {}) => {
    const listeners = new Map();
    const attrs = new Map();
    const children = [];
    return {
      id,
      value: '',
      type: 'text',
      hidden: false,
      disabled: false,
      textContent: '',
      dataset: {},
      focused: 0,
      children,
      focus() {
        this.focused += 1;
      },
      append(node) {
        children.push(node);
      },
      remove() {
        this.removed = true;
      },
      getAttribute: k => attrs.get(k) ?? null,
      setAttribute: (k, v) => attrs.set(k, v),
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, ev = {}) {
        for (const fn of listeners.get(type) || []) {
          fn(ev);
        }
      },
      ...extra,
    };
  };

  // /oauth/callback?error=access_denied hides form, sets tone=error, reveals return link.
  const oauthEls = new Map([
    ['auth-status', makeEl('auth-status')],
    ['sign-in-form', makeEl('sign-in-form')],
    ['return-to-sign-in', makeEl('return-to-sign-in', { hidden: true })],
  ]);
  const blockedStorageWin = {
    location: {
      href: 'https://app.affine.pro/oauth/callback?error=access_denied&error_description=User+cancelled+login',
      pathname: '/oauth/callback',
      search: '?error=access_denied&error_description=User+cancelled+login',
      origin: 'https://app.affine.pro',
      replace() {},
    },
    get sessionStorage() {
      throw new DOMException('Denied', 'SecurityError');
    },
    get localStorage() {
      throw new DOMException('Denied', 'SecurityError');
    },
    fetch: async () => ({ ok: false, status: 404 }),
  };
  const oauthErrRes = await bootSignInPage({
    win: blockedStorageWin,
    doc: { getElementById: id => oauthEls.get(id) ?? null },
  });
  assert.equal(oauthErrRes?.ok, false);
  assert.equal(oauthErrRes?.error, 'access_denied');
  assert.equal(oauthEls.get('sign-in-form').hidden, true);
  assert.equal(oauthEls.get('return-to-sign-in').hidden, false);
  assert.equal(oauthEls.get('auth-status').dataset.tone, 'error');
  assert.equal(oauthEls.get('auth-status').textContent, 'User cancelled login');

  // Sign-in form synchronous submit guard, single-flight OTP lock, Turnstile error retry, and session probe:
  let releaseCaptcha;
  const captchaPending = new Promise(r => {
    releaseCaptcha = r;
  });
  let releaseOtpSubmit;
  const otpPending = new Promise(r => {
    releaseOtpSubmit = r;
  });
  let otpPostCount = 0;
  let preflightCount = 0;
  const docListeners = new Map();
  const createdButtons = [];
  const signInEls = new Map([
    ['auth-card', makeEl('auth-card')],
    ['auth-status', makeEl('auth-status')],
    ['sign-in-form', makeEl('sign-in-form')],
    ['step-email', makeEl('step-email')],
    ['step-password', makeEl('step-password', { hidden: true })],
    ['step-otp', makeEl('step-otp', { hidden: true })],
    ['email', makeEl('email', { value: 'alice@example.com' })],
    ['password', makeEl('password', { type: 'password' })],
    ['otp', makeEl('otp')],
    ['submit-button', makeEl('submit-button')],
    ['password-submit-button', makeEl('password-submit-button')],
    ['otp-submit-button', makeEl('otp-submit-button')],
    ['toggle-password-btn', makeEl('toggle-password-btn')],
    ['turnstile-container', makeEl('turnstile-container')],
    ['session-continue', makeEl('session-continue', { hidden: true })],
    ['continue-session-btn', makeEl('continue-session-btn')],
  ]);
  const signInDoc = {
    head: { append() {} },
    querySelectorAll: () => [],
    createElement: tag => {
      const el = makeEl(`created-${tag}-${createdButtons.length}`);
      createdButtons.push(el);
      return el;
    },
    getElementById: id =>
      signInEls.get(id) ?? createdButtons.find(b => b.id === id) ?? null,
    addEventListener: (type, fn) => docListeners.set(type, fn),
    removeEventListener: type => docListeners.delete(type),
  };

  const bootPromise = bootSignInPage({
    win: {
      location: {
        href: 'https://app.affine.pro/sign-in',
        pathname: '/sign-in',
        search: '',
        origin: 'https://app.affine.pro',
        replace() {},
      },
      fetch: async () => ({ ok: false, status: 404 }),
    },
    doc: signInDoc,
    fetchImpl: async url => {
      if (url === '/api/auth/captcha') {
        await captchaPending;
        return {
          ok: true,
          status: 200,
          json: async () => ({ provider: 'turnstile', siteKey: '0xTest' }),
        };
      }
      if (url === '/api/auth/session') {
        return {
          ok: true,
          status: 200,
          json: async () => ({ user: { email: 'signed@example.com' } }),
        };
      }
      if (url === '/api/auth/preflight') {
        preflightCount += 1;
        return {
          ok: true,
          status: 200,
          json: async () => ({
            methods: {
              password: { available: true },
              magicLink: { available: true },
            },
          }),
        };
      }
      if (url === '/api/auth/sign-in') {
        return {
          ok: false,
          status: 400,
          json: async () => ({ name: 'WRONG_SIGN_IN_CREDENTIALS' }),
        };
      }
      if (url === '/api/auth/magic-link') {
        otpPostCount += 1;
        await otpPending;
        return { ok: true, status: 201 };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Submit listener MUST already be bound synchronously before captcha resolves!
  let preventedEarly = false;
  signInEls.get('sign-in-form').dispatch('submit', {
    preventDefault() {
      preventedEarly = true;
    },
  });
  assert.equal(preventedEarly, true);
  assert.equal(preflightCount, 1);

  // Release captcha -> Turnstile script injected -> simulate script error.
  releaseCaptcha();
  const page = await bootPromise;
  await drainMicrotasks();

  // Existing session banner rendered with "Continue as signed@example.com".
  assert.equal(signInEls.get('session-continue').hidden, false);
  assert.equal(
    signInEls.get('continue-session-btn').textContent,
    'Continue as signed@example.com'
  );

  // Script error shows readable error and mounts #retry-captcha-btn.
  const injectedScript = createdButtons.find(
    b => b.src === TURNSTILE_SCRIPT_URL
  );
  assert.ok(injectedScript);
  injectedScript.dispatch('error');
  assert.ok(
    signInEls
      .get('auth-status')
      .textContent.includes('Verification unavailable')
  );
  assert.ok(signInDoc.getElementById('retry-captcha-btn'));

  // Password step auto-focused #password, toggle button switches Show/Hide, Escape returns to email.
  assert.equal(page.getStep(), 'password');
  assert.ok(signInEls.get('password').focused >= 1);
  signInEls.get('toggle-password-btn').dispatch('click');
  assert.equal(signInEls.get('password').type, 'text');
  assert.equal(signInEls.get('toggle-password-btn').textContent, 'Hide');
  docListeners.get('keydown')?.({ key: 'Escape', preventDefault() {} });
  assert.equal(page.getStep(), 'email');
  assert.equal(signInEls.get('password').type, 'password');

  // 400 WRONG_SIGN_IN_CREDENTIALS maps to human-readable message.
  const badPwd = await submitSignInForm({
    fetchImpl: async () => ({
      ok: false,
      status: 400,
      json: async () => ({ name: 'WRONG_SIGN_IN_CREDENTIALS' }),
    }),
    email: 'a@b.com',
    password: 'wrong',
  });
  assert.equal(badPwd.ok, false);
  assert.equal(badPwd.errorCode, 'WRONG_SIGN_IN_CREDENTIALS');

  // Double-submit on OTP step is blocked by single-flight lock (only 1 POST).
  const otpPageEls = new Map([
    ['auth-card', makeEl('auth-card')],
    ['auth-status', makeEl('auth-status')],
    ['sign-in-form', makeEl('sign-in-form')],
    ['email', makeEl('email', { value: 'otp@example.com' })],
    ['otp', makeEl('otp', { value: '654321' })],
    ['otp-submit-button', makeEl('otp-submit-button')],
  ]);
  const otpPage = await bootSignInPage({
    win: {
      location: {
        href: 'https://app.affine.pro/sign-in',
        pathname: '/sign-in',
        search: '',
        origin: 'https://app.affine.pro',
        replace() {},
      },
      fetch: async () => ({ ok: false, status: 404 }),
    },
    doc: {
      getElementById: id => otpPageEls.get(id) ?? null,
      addEventListener() {},
      removeEventListener() {},
    },
    fetchImpl: async url => {
      if (url === '/api/auth/captcha') return { ok: false, status: 404 };
      if (url === '/api/auth/preflight') {
        return {
          ok: true,
          status: 200,
          json: async () => ({ methods: { magicLink: { available: true } } }),
        };
      }
      if (url === '/api/auth/sign-in') return { ok: true, status: 200 };
      if (url === '/api/auth/magic-link') {
        otpPostCount += 1;
        await otpPending;
        return { ok: true, status: 201 };
      }
      return { ok: false, status: 404 };
    },
  });
  // Step 1 -> transitions to otp step
  otpPageEls.get('sign-in-form').dispatch('submit', { preventDefault() {} });
  await drainMicrotasks();
  otpPageEls.get('otp').value = '654321';
  // Double-click OTP submit while first is in-flight
  otpPageEls.get('sign-in-form').dispatch('submit', { preventDefault() {} });
  otpPageEls.get('sign-in-form').dispatch('submit', { preventDefault() {} });
  assert.equal(otpPageEls.get('otp-submit-button').disabled, true);
  assert.equal(otpPostCount, 1);
  releaseOtpSubmit();
  await drainMicrotasks();
  otpPage.dispose();
  page.dispose();
});

void test('boot module fallback, flush timeout & location.replace, collapsed caret menu, NaN clock self-heal, and sandbox/redirect/CSP/a11y', async () => {
  // Dynamic import failure triggers fallback via location.replace instead of hanging on #boot.
  const replacedUrls = [];
  const manifestJson = JSON.stringify({
    shellVersion: 'mobile-v1',
    shell_build_id: 'entryhash12345',
    assetBaseUrl: '/mobile/',
    appEntryJs: '/src/default-app-entry.js',
    workers: {},
    fonts: {},
  });
  const b02Doc = {
    createElement: () => ({
      getContext: () => ({ getExtension: () => ({ loseContext() {} }) }),
    }),
    getElementById: id => {
      if (id === 'affine-build-manifest') return { textContent: manifestJson };
      if (id === 'app-canvas')
        return { addEventListener() {}, removeEventListener() {} };
      if (id === 'ime') return { readOnly: false };
      if (id === 'boot') return { dataset: {}, remove() {} };
      if (id === 'boot-message') return { textContent: '' };
      return null;
    },
    querySelectorAll: () => [],
  };
  const b02Res = await bootWebHost({
    win: {
      navigator: {},
      location: {
        href: 'https://app.affine.pro/workspace/ws-1/doc-1',
        replace: url => replacedUrls.push(url),
        assign: () => {
          throw new Error('automatic fallback must use replace, not assign');
        },
      },
    },
    doc: b02Doc,
    importModule: async specifier => {
      assert.equal(
        specifier,
        'https://app.affine.pro/mobile/src/default-app-entry.js?v=entryhash12345'
      );
      throw new TypeError('404 module');
    },
  });
  assert.equal(b02Res?.fallback, true);
  assert.equal(replacedUrls.length, 1);
  assert.equal(new URL(replacedUrls[0]).searchParams.get('shell'), 'legacy');

  // flushBeforeNavigation times out cleanly without navigating.
  const timeoutRes = await flushBeforeNavigation({
    pauseInput() {},
    flushPendingWrites: () => new Promise(() => {}),
    flushTimeoutMs: 25,
    navigate() {
      throw new Error('must not navigate on flush timeout');
    },
    resumeInput() {},
    targetUrl: '/?shell=legacy',
  });
  assert.deepEqual(timeoutRes, { navigated: false, reason: 'flush-timeout' });

  // Collapsed caret (rects: []) still shows Paste / Select All menu.
  const collapsed = computeSelectionOverlayLayout({
    viewport: { width: 390, height: 844 },
    rects: [],
    caretStart: { x: 120, y: 240, height: 22, dir: 'ltr' },
    caretEnd: { x: 120, y: 240, height: 22, dir: 'ltr' },
    actions: ['paste', 'select-all'],
    canPaste: true,
  });
  assert.equal(collapsed.menu.visible, true);
  assert.deepEqual(
    collapsed.menu.items.map(i => i.id),
    ['paste', 'select-all']
  );

  // sanitizeEmbedSandbox("") returns "" (zero-permission sandbox); only undefined/null default to allow-scripts.
  assert.equal(sanitizeEmbedSandbox(''), '');
  assert.equal(sanitizeEmbedSandbox('   '), '');
  assert.equal(sanitizeEmbedSandbox(null), 'allow-scripts');
  assert.equal(sanitizeEmbedSandbox(undefined), 'allow-scripts');

  // isAllowedRedirectTarget blocks same-hostname http: downgrade and different port from https:.
  assert.equal(
    isAllowedRedirectTarget(
      'http://app.affine.pro:8080/downgrade',
      'https://app.affine.pro'
    ),
    false
  );
  assert.equal(
    isAllowedRedirectTarget(
      'http://app.affine.pro/downgrade',
      'https://app.affine.pro'
    ),
    false
  );
  assert.equal(
    isAllowedRedirectTarget(
      'https://app.affine.pro/workspace/ws-1',
      'https://app.affine.pro'
    ),
    true
  );

  // index.html and sign-in.html CSP include form-action 'self'.
  assert.ok(
    readFileSync(join(WEB_ROOT, 'index.html'), 'utf8').includes(
      "form-action 'self'"
    )
  );
  assert.ok(
    readFileSync(join(WEB_ROOT, 'sign-in.html'), 'utf8').includes(
      "form-action 'self'"
    )
  );

  // a11y.js keeps tabindex="-1" while inactive, cleans descendants on parent remove, restores ime.tabIndex on 'none'.
  const makeA11yEl = () => {
    const attrs = new Map();
    return {
      inert: false,
      attrs,
      children: [],
      setAttribute: (k, v) => attrs.set(k, v),
      removeAttribute: k => attrs.delete(k),
      append(c) {
        this.children.push(c);
      },
      remove() {},
    };
  };
  const fakeIme = { tabIndex: 0, readOnly: false, blur() {} };
  const a11y = createA11yTree({
    doc: { createElement: () => makeA11yEl() },
    root: makeA11yEl(),
    ime: fakeIme,
    embedLayer: makeA11yEl(),
  });
  a11y.setFocusOwner('ime');
  const inserted = a11y.upsertNode({
    id: 'parent-n',
    role: 'group',
    label: 'Parent',
    tabIndex: 0,
  });
  assert.equal(inserted.attrs.get('tabindex'), '-1');
  a11y.upsertNode({
    id: 'child-n',
    parentId: 'parent-n',
    role: 'button',
    label: 'Child',
    tabIndex: 0,
  });
  assert.ok(a11y.getNode('child-n'));
  a11y.removeNode('parent-n');
  assert.equal(a11y.getNode('parent-n'), null);
  assert.equal(a11y.getNode('child-n'), null);
  a11y.setFocusOwner('a11y');
  assert.equal(fakeIme.tabIndex, -1);
  a11y.setFocusOwner('none');
  assert.equal(fakeIme.tabIndex, 0);

  // Corrupt NaN clock timestamp in IDB self-heals instead of producing Invalid Date DataError.
  const storeRows = {
    clocks: new Map([
      ['doc-nan', { docId: 'doc-nan', timestamp: 'not-a-date' }],
    ]),
    updates: [],
    peerClocks: new Map(),
  };
  const fakeReq = value => {
    const req = { result: value, onsuccess: null, onerror: null };
    queueMicrotask(() => req.onsuccess?.());
    return req;
  };
  const fakeDb = {
    close() {},
    transaction() {
      const tx = {
        oncomplete: null,
        onerror: null,
        onabort: null,
        objectStore(name) {
          if (name === 'clocks') {
            return {
              get: k => fakeReq(storeRows.clocks.get(k)),
              put: v => {
                storeRows.clocks.set(v.docId, v);
                return fakeReq(undefined);
              },
            };
          }
          if (name === 'updates') {
            return {
              add: row => {
                if (
                  !(row.createdAt instanceof Date) ||
                  Number.isNaN(row.createdAt.getTime())
                ) {
                  throw new DOMException('Invalid key', 'DataError');
                }
                storeRows.updates.push(row);
                return fakeReq(undefined);
              },
            };
          }
          return {
            get: () => fakeReq(undefined),
            put: () => fakeReq(undefined),
          };
        },
      };
      queueMicrotask(() => queueMicrotask(() => tx.oncomplete?.()));
      return tx;
    },
  };
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'nan-clock-heal',
    indexedDB: {
      open() {
        const req = {
          result: fakeDb,
          onsuccess: null,
          onerror: null,
          onupgradeneeded: null,
        };
        queueMicrotask(() => req.onsuccess?.());
        return req;
      },
    },
    now: () => 1_700_000_000_000,
  });
  await storage.pushDocUpdate({
    docId: 'doc-nan',
    bin: new Uint8Array([1, 2, 3]),
  });
  storage.close();
  assert.equal(storeRows.updates.length, 1);
  assert.equal(storeRows.updates[0].createdAt.getTime(), 1_700_000_000_000);
});

void test('bootWebHost import failure preserves flush-guarded retryFallback instead of bare reload', async () => {
  const replacedUrls = [];
  let flushAttempts = 0;
  let flushShouldFail = true;
  let retryHandler = null;
  const bootEl = {
    dataset: {},
    children: [],
    append(node) {
      this.children.push(node);
    },
    remove() {},
  };
  const retryBtn = {
    id: 'gpu-fallback-retry',
    type: 'button',
    textContent: '',
    hidden: false,
    onclick: null,
    setAttribute() {},
    addEventListener(type, fn) {
      if (type === 'click') retryHandler = fn;
    },
    click() {
      return (this.onclick || retryHandler)?.();
    },
  };
  const doc = {
    createElement: tag =>
      tag === 'canvas'
        ? { getContext: type => (type === 'webgl2' ? {} : null) }
        : retryBtn,
    getElementById: id => {
      if (id === 'app-canvas') {
        return {
          getContext: type => (type === 'webgl2' ? {} : null),
          addEventListener() {},
          removeEventListener() {},
        };
      }
      if (id === 'affine-build-manifest') {
        return {
          textContent: JSON.stringify({
            shell_build_id: 'buildhash12345',
            assetBaseUrl: '/mobile/',
            appEntryJs: '/src/default-app-entry.js',
          }),
        };
      }
      if (id === 'boot') return bootEl;
      if (id === 'boot-message') return { textContent: '' };
      if (id === 'gpu-fallback-retry') {
        return bootEl.children.includes(retryBtn) ? retryBtn : null;
      }
      return null;
    },
    querySelectorAll: () => [],
  };

  const res = await bootWebHost({
    win: {
      navigator: {},
      location: {
        href: 'https://app.affine.pro/workspace/ws-1/doc-1',
        replace: url => replacedUrls.push(url),
        assign: () => {
          throw new Error('must use replace, not assign');
        },
      },
    },
    doc,
    flushPendingWrites: async () => {
      flushAttempts += 1;
      if (flushShouldFail) {
        throw new Error('idb-locked');
      }
      return { ok: true, pendingCount: 0 };
    },
    importModule: async () => {
      throw new TypeError('entry module 503');
    },
  });

  assert.equal(res.fallback, false);
  assert.equal(res.fatal, true);
  assert.equal(res.retryable, true);
  assert.equal(res.gpuRecovery.getState().status, 'fallback-blocked');
  assert.equal(flushAttempts, 1);
  assert.equal(replacedUrls.length, 0);
  assert.ok(
    retryBtn.onclick || retryHandler,
    'must mount retry button wired to retryFallback'
  );

  // Clicking Retry while flush still fails MUST NOT navigate or drop unsaved edits.
  await retryBtn.click();
  await drainMicrotasks();
  assert.equal(flushAttempts, 2);
  assert.equal(replacedUrls.length, 0);
  assert.equal(res.gpuRecovery.getState().status, 'fallback-blocked');

  // Once flush recovers, clicking Retry flushes and navigates to ?shell=legacy.
  flushShouldFail = false;
  await retryBtn.click();
  await drainMicrotasks();
  assert.equal(flushAttempts, 3);
  assert.equal(replacedUrls.length, 1);
  assert.equal(new URL(replacedUrls[0]).searchParams.get('shell'), 'legacy');
});

void test('Turnstile-enabled sign-in allows step-otp 6-digit code submit after token reset', async () => {
  const makeEl = (id, extra = {}) => {
    const listeners = new Map();
    return {
      id,
      value: '',
      type: 'text',
      hidden: false,
      disabled: false,
      textContent: '',
      dataset: {},
      children: [],
      focus() {},
      append(node) {
        this.children.push(node);
      },
      remove() {},
      getAttribute: () => null,
      setAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, ev = {}) {
        const handlers = listeners.get(type) || [];
        return Promise.all(handlers.map(fn => fn(ev)));
      },
      ...extra,
    };
  };

  let resetCalls = 0;
  let magicLinkPostCalls = 0;
  let sendCodeCalls = 0;
  const redirected = [];
  const els = new Map([
    ['auth-card', makeEl('auth-card')],
    ['auth-status', makeEl('auth-status')],
    ['sign-in-form', makeEl('sign-in-form')],
    ['step-email', makeEl('step-email')],
    ['step-password', makeEl('step-password', { hidden: true })],
    ['step-otp', makeEl('step-otp', { hidden: true })],
    ['email', makeEl('email', { value: 'otp-turnstile@example.com' })],
    ['password', makeEl('password', { type: 'password' })],
    ['otp', makeEl('otp', { value: '123456' })],
    ['submit-button', makeEl('submit-button')],
    ['password-submit-button', makeEl('password-submit-button')],
    ['otp-submit-button', makeEl('otp-submit-button')],
    ['turnstile-container', makeEl('turnstile-container')],
  ]);

  let turnstileCallback = null;
  const page = await bootSignInPage({
    win: {
      location: {
        href: 'https://app.affine.pro/sign-in',
        pathname: '/sign-in',
        search: '',
        origin: 'https://app.affine.pro',
        replace: url => redirected.push(url),
      },
      turnstile: {
        render: (_container, opts) => {
          turnstileCallback = opts.callback;
          return 'widget-1';
        },
        reset: () => {
          resetCalls += 1;
        },
      },
      fetch: async () => ({ ok: false, status: 404 }),
    },
    doc: {
      head: { append() {} },
      querySelectorAll: () => [],
      createElement: tag => makeEl(`el-${tag}`),
      getElementById: id => els.get(id) ?? null,
      addEventListener() {},
      removeEventListener() {},
    },
    fetchImpl: async url => {
      if (url === '/api/auth/captcha') {
        return {
          ok: true,
          status: 200,
          json: async () => ({ provider: 'turnstile', siteKey: '0xSiteKey' }),
        };
      }
      if (url === '/api/auth/session') {
        return { ok: true, status: 200, json: async () => ({}) };
      }
      if (url === '/api/auth/preflight') {
        return {
          ok: true,
          status: 200,
          json: async () => ({
            methods: {
              password: { available: false },
              magicLink: { available: true },
            },
          }),
        };
      }
      if (url === '/api/auth/sign-in') {
        sendCodeCalls += 1;
        return { ok: true, status: 201, json: async () => ({}) };
      }
      if (url === '/api/auth/magic-link') {
        magicLinkPostCalls += 1;
        return { ok: true, status: 201, json: async () => ({}) };
      }
      return { ok: false, status: 404, json: async () => ({}) };
    },
  });

  // Step 1: Turnstile solves -> submit email -> preflight -> magic-link send resets Turnstile -> enters step-otp.
  assert.ok(turnstileCallback, 'Turnstile widget must render');
  turnstileCallback('tok-123');
  await els.get('sign-in-form').dispatch('submit', { preventDefault() {} });
  assert.equal(sendCodeCalls, 1);
  assert.equal(resetCalls, 1);
  assert.equal(page.getStep(), 'otp');

  // Step 2: With captchaToken now null on step-otp, submitting 6-digit OTP MUST succeed!
  els.get('otp').value = '123456';
  await els.get('sign-in-form').dispatch('submit', { preventDefault() {} });
  assert.equal(magicLinkPostCalls, 1);
  assert.equal(redirected.length, 1);
  assert.equal(els.get('auth-status').textContent, 'Signed in.');
});

void test('openDoc and appendParagraph share pendingWrites barrier, retry failed deltas, and guard stale/disposed Wasm sessions', async () => {
  const createdSessions = [];
  class FakeWasmSession {
    constructor(docId, clientId) {
      this.docId = docId;
      this.clientId = clientId;
      this.paragraphs = [];
      this.appendCalls = 0;
      this.freed = 0;
      createdSessions.push(this);
    }
    apply_update_v1(bytes) {
      if (bytes && bytes[0] === 0xff) {
        throw new Error('corrupt-update-frame');
      }
      const text = new TextDecoder().decode(bytes);
      if (text.startsWith('delta:')) {
        const idx = text.indexOf(':', 6);
        this.paragraphs.push(idx >= 0 ? text.slice(idx + 1) : text);
      } else {
        this.paragraphs.push(`hydrated:${bytes.byteLength}`);
      }
    }
    append_paragraph(text) {
      this.appendCalls += 1;
      this.paragraphs.push(text);
      return new TextEncoder().encode(`delta:${this.docId}:${text}`);
    }
    append_paragraph_with_snapshot(text) {
      const delta = this.append_paragraph(text);
      return { delta, snapshotJson: this.read_snapshot_json() };
    }
    initialize_page(title, firstParagraph) {
      if (this.paragraphs.length > 0) {
        throw new Error(
          'Document session is already initialized with existing blocks'
        );
      }
      this.title = title;
      this.paragraphs.push(firstParagraph);
      return new TextEncoder().encode(`delta:${this.docId}:${firstParagraph}`);
    }
    read_snapshot_json() {
      return JSON.stringify({
        docId: this.docId,
        title: this.title || this.docId,
        paragraphs: [...this.paragraphs],
      });
    }
    free() {
      if (this.freed > 0) {
        throw new Error('double-free on WasmLocalDocSession');
      }
      this.freed += 1;
    }
  }

  let releaseBatchLock = null;
  let onEnterBatchLock = null;
  let blockNextBatch = false;
  let failNextBatch = false;
  const persistedBatches = [];
  const rawResolvers = new Map();
  const makeStorage = wsId => ({
    wsId,
    closed: false,
    close() {
      this.closed = true;
    },
    setCrdtCodecs() {},
    async getDocRaw(docId) {
      if (rawResolvers.has(docId)) {
        return rawResolvers.get(docId)();
      }
      const updates = persistedBatches
        .flat()
        .filter(item => item.wsId === wsId && item.docId === docId)
        .map(item => new TextEncoder().encode(item.text));
      if (docId.startsWith('empty-')) {
        return updates.length > 0 ? { snapshot: null, updates } : null;
      }
      return { snapshot: new Uint8Array([1, 2, 3]), updates };
    },
    async pushDocUpdatesBatch(batch) {
      if (blockNextBatch) {
        await new Promise(resolve => {
          releaseBatchLock = resolve;
          onEnterBatchLock?.();
        });
      }
      if (failNextBatch) {
        failNextBatch = false;
        throw new Error('transient-idb-lock-error');
      }
      persistedBatches.push(
        batch.map(item => ({
          wsId,
          docId: item.docId,
          text: new TextDecoder().decode(item.bin),
        }))
      );
    },
    async pushDocUpdate(item) {
      return this.pushDocUpdatesBatch([item]);
    },
  });

  const assignedUrls = [];
  const manifestJson = JSON.stringify({
    shellVersion: 'mobile-v1',
    shell_build_id: 'docsession123',
    assetBaseUrl: '/mobile/',
    mainWasmJs: '/pkg/playground.js',
  });
  const hostDoc = {
    createElement: () => ({
      getContext: type => (type === 'webgl2' ? {} : null),
    }),
    getElementById: id => {
      if (id === 'affine-build-manifest') return { textContent: manifestJson };
      if (id === 'app-canvas') {
        return {
          getContext: type => (type === 'webgl2' ? {} : null),
          addEventListener() {},
          removeEventListener() {},
        };
      }
      if (id === 'ime') return { readOnly: false };
      if (id === 'boot') return { dataset: {}, append() {}, remove() {} };
      if (id === 'boot-message') return { textContent: '' };
      return null;
    },
    querySelectorAll: () => [],
  };

  let throwOnLocalStorage = false;
  const backingStorage = new Map();
  const safeFakeStorage = {
    getItem: k => backingStorage.get(k) ?? null,
    setItem: (k, v) => backingStorage.set(k, String(v)),
    removeItem: k => backingStorage.delete(k),
  };

  const ws1Storage = makeStorage('ws-1');
  const host = await bootWebHost({
    win: {
      navigator: {},
      location: {
        href: 'https://app.affine.pro/workspace/ws-1/doc-1',
        assign: url => assignedUrls.push(url),
        replace: url => assignedUrls.push(url),
      },
      get localStorage() {
        if (throwOnLocalStorage) {
          throw new DOMException('Blocked storage', 'SecurityError');
        }
        return safeFakeStorage;
      },
    },
    doc: hostDoc,
    workspaceStorage: ws1Storage,
    importModule: async () => ({
      WasmLocalDocSession: FakeWasmSession,
      merge_updates_v1: updates => updates[0] || new Uint8Array(),
      extract_subdoc_ids: () => [],
    }),
  });

  // 1. Safe storage wrapper allows reads on SecurityError while explicit writes propagate SecurityError.
  throwOnLocalStorage = true;
  assert.deepEqual(host.getLocalWorkspaceIds(), []);
  assert.equal(host.getWebPreference('theme'), null);
  assert.throws(() => host.setLocalWorkspaceIds(['ws-1'], 'ws-1'), {
    name: 'SecurityError',
  });
  throwOnLocalStorage = false;

  // 2. Shell-switch navigation waits for in-flight appendParagraph waiting on workspace lock.
  const session1 = await host.openDoc('doc-1');
  assert.ok(session1);
  let notifyStep2Locked;
  const step2LockedPromise = new Promise(resolve => {
    notifyStep2Locked = resolve;
  });
  onEnterBatchLock = () => {
    onEnterBatchLock = null;
    notifyStep2Locked();
  };
  blockNextBatch = true;
  const appendInFlight = session1.appendParagraph('in-flight-edit');
  await step2LockedPromise;
  assert.equal(host.pendingWrites.isFlushing(), true);

  let navSettled = false;
  const navPromise = host
    .navigateWithFlush('https://app.affine.pro/?shell=legacy')
    .then(res => {
      navSettled = true;
      return res;
    });
  await drainMicrotasks();
  assert.equal(
    navSettled,
    false,
    'Shell switch must wait while appendParagraph commit is still awaiting workspace lock'
  );
  assert.equal(assignedUrls.length, 0);

  blockNextBatch = false;
  releaseBatchLock();
  const [appendRes, navRes] = await Promise.all([appendInFlight, navPromise]);
  assert.equal(navRes.navigated, true);
  assert.equal(assignedUrls.length, 1);
  assert.deepEqual(appendRes.snapshot.paragraphs, [
    'hydrated:3',
    'in-flight-edit',
  ]);
  assert.equal(persistedBatches.length, 1);
  assert.equal(persistedBatches[0][0].text, 'delta:doc-1:in-flight-edit');

  // 3. Transient write failure retains exact Wasm delta in pendingWrites and commits on retry without re-appending.
  failNextBatch = true;
  await assert.rejects(
    () => session1.appendParagraph('retry-me'),
    /transient-idb-lock-error/
  );
  assert.equal(host.pendingWrites.pendingCount(), 1);
  assert.equal(createdSessions[0].appendCalls, 2);

  const retryNav = await host.navigateWithFlush(
    'https://app.affine.pro/?shell=legacy&retry=1'
  );
  assert.equal(retryNav.navigated, true);
  assert.equal(host.pendingWrites.pendingCount(), 0);
  assert.equal(
    createdSessions[0].appendCalls,
    2,
    'Retry flush must persist buffered delta without re-mutating Wasm'
  );
  assert.equal(persistedBatches.length, 2);
  assert.equal(persistedBatches[1][0].text, 'delta:doc-1:retry-me');

  // 3b. Reopening the same document after a transient write failure preserves the active session
  //     if pendingWrites still fails, and once storage recovers, flushes before hydrating so both
  //     the active canvas session and reopened storage contain exactly one copy of the paragraph.
  failNextBatch = true;
  await assert.rejects(
    () => session1.appendParagraph('reopen-one'),
    /transient-idb-lock-error/
  );
  assert.equal(host.pendingWrites.pendingCount(), 1);
  failNextBatch = true;
  await assert.rejects(() => host.openDoc('doc-1'), /transient-idb-lock-error/);
  assert.equal(
    host.activeDocSession,
    session1,
    'Failed flush on reopen must keep existing activeDocSession intact'
  );
  assert.ok(session1.getSnapshot().paragraphs.includes('reopen-one'));

  const reopenedSession1 = await host.openDoc('doc-1');
  assert.ok(reopenedSession1);
  assert.equal(host.pendingWrites.pendingCount(), 0);
  assert.deepEqual(reopenedSession1.getSnapshot().paragraphs, [
    'hydrated:3',
    'in-flight-edit',
    'retry-me',
    'reopen-one',
  ]);
  const verifyReopenAgain = await host.openDoc('doc-1');
  assert.deepEqual(verifyReopenAgain.getSnapshot().paragraphs, [
    'hydrated:3',
    'in-flight-edit',
    'retry-me',
    'reopen-one',
  ]);

  // 3c. Reopen lifecycle seals old session before snapshot read:
  //     - An append started BEFORE openDoc drains first so both active session and storage contain it once;
  //     - An append attempted on the old session AFTER openDoc has drained & begun reading getDocRaw
  //       is rejected immediately without writing behind the new session's back.
  let notifyBatchLocked;
  const batchLockedPromise = new Promise(resolve => {
    notifyBatchLocked = resolve;
  });
  onEnterBatchLock = () => {
    onEnterBatchLock = null;
    notifyBatchLocked();
  };
  blockNextBatch = true;
  const preSealAppend = verifyReopenAgain.appendParagraph('before-seal');
  await batchLockedPromise;

  let resolveGatedGetRaw;
  let notifyEnteredGetRaw;
  const enteredGetRawPromise = new Promise(resolve => {
    notifyEnteredGetRaw = resolve;
  });
  rawResolvers.set(
    'doc-1',
    () =>
      new Promise(resolve => {
        resolveGatedGetRaw = resolve;
        notifyEnteredGetRaw(resolve);
      })
  );
  const gatedReopen = host.openDoc('doc-1');
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(
    resolveGatedGetRaw,
    undefined,
    'openDoc must wait for in-flight appendParagraph before calling getDocRaw'
  );
  blockNextBatch = false;
  releaseBatchLock();
  await preSealAppend;
  await enteredGetRawPromise;
  assert.equal(typeof resolveGatedGetRaw, 'function');

  // While getDocRaw is in flight (old session sealed), old session rejects late edits cleanly.
  await assert.rejects(
    () => verifyReopenAgain.appendParagraph('late-after-seal'),
    /Document session is disposed/
  );
  rawResolvers.delete('doc-1');
  resolveGatedGetRaw({
    snapshot: new Uint8Array([1, 2, 3]),
    updates: persistedBatches.flatMap(b =>
      b.map(item => new TextEncoder().encode(item.text))
    ),
  });
  const afterGatedReopen = await gatedReopen;
  assert.ok(afterGatedReopen);
  const expectedAfterGated = afterGatedReopen.getSnapshot().paragraphs;
  assert.deepEqual(expectedAfterGated, [
    'hydrated:3',
    'in-flight-edit',
    'retry-me',
    'reopen-one',
    'before-seal',
  ]);

  // 3d. Product `createIfMissing` path initializes an unseeded local document via `WasmLocalDocSession::initialize_page`.
  assert.equal(await host.openDoc('empty-doc-1'), null);
  const initializedSession = await host.openDoc('empty-doc-1', {
    createIfMissing: {
      title: 'Created Page',
      firstParagraph: 'Seeded By Host',
    },
  });
  assert.ok(initializedSession);
  assert.deepEqual(initializedSession.getSnapshot().paragraphs, [
    'Seeded By Host',
  ]);
  const reopenedEmptyDoc = await host.openDoc('empty-doc-1');
  assert.deepEqual(reopenedEmptyDoc.getSnapshot().paragraphs, [
    'Seeded By Host',
  ]);
  await host.openDoc('doc-1');
  const reloadedCheck = await host.openDoc('doc-1');
  assert.deepEqual(
    reloadedCheck.getSnapshot().paragraphs,
    expectedAfterGated,
    'Every successful edit must appear in both activeDocSession and reloaded storage exactly once'
  );

  // 4. Error in apply_update_v1 frees Wasm session immediately (zero Wasm leak).
  rawResolvers.set('doc-corrupt', async () => ({
    snapshot: new Uint8Array([0xff]),
    updates: [],
  }));
  await assert.rejects(
    () => host.openDoc('doc-corrupt'),
    /corrupt-update-frame/
  );
  const corruptWasm = createdSessions.find(s => s.docId === 'doc-corrupt');
  assert.equal(corruptWasm?.freed, 1);

  // 5. Concurrent openDoc('doc-slow') superseded by openDoc('doc-fast') frees slow session and keeps doc-fast active.
  let resolveSlowRaw;
  let notifyEnteredSlowRaw;
  const enteredSlowRawPromise = new Promise(resolve => {
    notifyEnteredSlowRaw = resolve;
  });
  rawResolvers.set(
    'doc-slow',
    () =>
      new Promise(resolve => {
        resolveSlowRaw = resolve;
        notifyEnteredSlowRaw();
      })
  );
  const slowOpen = host.openDoc('doc-slow');
  await enteredSlowRawPromise;
  const fastSession = await host.openDoc('doc-fast');
  resolveSlowRaw({ snapshot: new Uint8Array([9, 9]), updates: [] });
  const slowResult = await slowOpen;
  assert.equal(slowResult, null);
  assert.equal(host.activeDocId, 'doc-fast');
  assert.equal(host.activeDocSession, fastSession);
  const slowWasm = createdSessions.find(s => s.docId === 'doc-slow');
  assert.equal(slowWasm?.freed, 1);

  // 5b. `openDoc(..., { createIfMissing })` blocked on storage persistence re-validates
  //     request sequence & host disposal upon resume (zero zombie session, zero Wasm leak).
  let notifyCreateSupersedeLocked;
  const createSupersedeLocked = new Promise(resolve => {
    notifyCreateSupersedeLocked = resolve;
  });
  onEnterBatchLock = () => {
    onEnterBatchLock = null;
    notifyCreateSupersedeLocked();
  };
  blockNextBatch = true;
  const supersededCreate = host.openDoc('empty-superseded', {
    createIfMissing: { title: 'Stale', firstParagraph: 'Stale Para' },
  });
  await createSupersedeLocked;

  const supersedingFastOpen = host.openDoc('doc-1');
  await drainMicrotasks();
  blockNextBatch = false;
  releaseBatchLock();

  const [supersededRes, supersedingRes] = await Promise.all([
    supersededCreate,
    supersedingFastOpen,
  ]);
  assert.equal(supersededRes, null);
  assert.ok(supersedingRes);
  assert.equal(host.activeDocId, 'doc-1');
  assert.equal(host.activeDocSession, supersedingRes);
  const supersededCreateWasm = createdSessions.find(
    s => s.docId === 'empty-superseded'
  );
  assert.equal(supersededCreateWasm?.freed, 1);

  // Restore `fastSession` as active for step 6 assertions below, then verify
  // workspace-switch (`workspaceGeneration`), `host.dispose()` during `createIfMissing`,
  // explicit `initialize_page` missing error, and `?create=1` route option parsing!
  const restoredFast = await host.openDoc('doc-fast');
  assert.ok(restoredFast);

  const { resolveInitialOpenDocOptions } =
    await import('../src/default-app-entry.js');
  assert.equal(resolveInitialOpenDocOptions(''), undefined);
  assert.equal(resolveInitialOpenDocOptions('?shell=native'), undefined);
  assert.deepEqual(
    resolveInitialOpenDocOptions(
      '?shell=native&create=1&title=Route%20Page&firstParagraph=From%20URL'
    ),
    {
      createIfMissing: {
        title: 'Route Page',
        firstParagraph: 'From URL',
      },
    }
  );

  {
    let releaseDisposeWrite;
    let notifyEnteredDisposeWrite;
    const enteredDisposeWrite = new Promise(resolve => {
      notifyEnteredDisposeWrite = resolve;
    });
    const disposableStorage = {
      workspaceId: 'ws-disposable',
      async getDocRaw() {
        return null;
      },
      async pushDocUpdate() {
        notifyEnteredDisposeWrite();
        await new Promise(resolve => {
          releaseDisposeWrite = resolve;
        });
      },
      async pushDocUpdatesBatch() {
        notifyEnteredDisposeWrite();
        await new Promise(resolve => {
          releaseDisposeWrite = resolve;
        });
      },
      close() {},
    };
    const disposableHost = await bootWebHost({
      win: {
        navigator: {},
        location: {
          href: 'https://app.affine.pro/workspace/ws-disposable/doc-init',
          assign() {},
          replace() {},
        },
        localStorage: safeFakeStorage,
      },
      doc: hostDoc,
      workspaceStorage: disposableStorage,
      importModule: async () => ({
        WasmLocalDocSession: FakeWasmSession,
        merge_updates_v1: updates => updates[0] || new Uint8Array(),
        extract_subdoc_ids: () => [],
      }),
    });
    const createdBeforeDispose = createdSessions.length;
    const disposeDuringCreate = disposableHost.openDoc('empty-disposed', {
      createIfMissing: { title: 'Disposed', firstParagraph: 'Never Active' },
    });
    await enteredDisposeWrite;
    disposableHost.dispose();
    releaseDisposeWrite();
    const disposedCreateRes = await disposeDuringCreate;
    assert.equal(disposedCreateRes, null);
    assert.equal(disposableHost.activeDocSession, null);
    assert.equal(disposableHost.activeDocId, null);
    const disposedCreateWasm = createdSessions
      .slice(createdBeforeDispose)
      .find(s => s.docId === 'empty-disposed');
    assert.equal(disposedCreateWasm?.freed, 1);
  }

  {
    let releaseWsSwitchWrite;
    let notifyEnteredWsSwitchWrite;
    const enteredWsSwitchWrite = new Promise(resolve => {
      notifyEnteredWsSwitchWrite = resolve;
    });
    const wsSwitchStorageA = {
      workspaceId: 'ws-switch-a',
      async getDocRaw() {
        return null;
      },
      async pushDocUpdate() {
        notifyEnteredWsSwitchWrite();
        await new Promise(resolve => {
          releaseWsSwitchWrite = resolve;
        });
      },
      async pushDocUpdatesBatch() {
        notifyEnteredWsSwitchWrite();
        await new Promise(resolve => {
          releaseWsSwitchWrite = resolve;
        });
      },
      close() {},
    };
    const wsSwitchHost = await bootWebHost({
      win: {
        navigator: {},
        location: {
          href: 'https://app.affine.pro/workspace/ws-switch-a/doc-init',
          assign() {},
          replace() {},
        },
        localStorage: safeFakeStorage,
      },
      doc: hostDoc,
      workspaceStorage: wsSwitchStorageA,
      importModule: async () => ({
        WasmLocalDocSession: FakeWasmSession,
        merge_updates_v1: updates => updates[0] || new Uint8Array(),
        extract_subdoc_ids: () => [],
      }),
    });
    const createdBeforeWsSwitch = createdSessions.length;
    const wsSwitchDuringCreate = wsSwitchHost.openDoc('empty-ws-switched', {
      createIfMissing: { title: 'Old WS', firstParagraph: 'Never Active' },
    });
    await enteredWsSwitchWrite;
    const switchPromise = wsSwitchHost.switchWorkspace({ id: 'ws-switch-b' });
    releaseWsSwitchWrite();
    const [wsSwitchedRes] = await Promise.all([
      wsSwitchDuringCreate,
      switchPromise,
    ]);
    assert.equal(wsSwitchedRes, null);
    assert.equal(wsSwitchHost.activeDocSession, null);
    assert.equal(wsSwitchHost.activeDocId, null);
    const wsSwitchedWasm = createdSessions
      .slice(createdBeforeWsSwitch)
      .find(s => s.docId === 'empty-ws-switched');
    assert.equal(wsSwitchedWasm?.freed, 1);
    wsSwitchHost.dispose();
  }

  {
    class NoInitWasmSession {
      constructor(docId, clientId) {
        this.docId = docId;
        this.clientId = clientId;
        this.freed = 0;
      }
      free() {
        this.freed += 1;
      }
    }
    const noInitInstances = [];
    class TrackedNoInitWasmSession extends NoInitWasmSession {
      constructor(docId, clientId) {
        super(docId, clientId);
        noInitInstances.push(this);
      }
    }
    const noInitHost = await bootWebHost({
      win: {
        navigator: {},
        location: {
          href: 'https://app.affine.pro/workspace/ws-no-init/doc-init',
          assign() {},
          replace() {},
        },
        localStorage: safeFakeStorage,
      },
      doc: hostDoc,
      workspaceStorage: {
        workspaceId: 'ws-no-init',
        async getDocRaw() {
          return null;
        },
        async pushDocUpdate() {},
        async pushDocUpdatesBatch() {},
        close() {},
      },
      importModule: async () => ({
        WasmLocalDocSession: TrackedNoInitWasmSession,
        merge_updates_v1: updates => updates[0] || new Uint8Array(),
        extract_subdoc_ids: () => [],
      }),
    });
    await assert.rejects(
      () =>
        noInitHost.openDoc('missing-init-fn', {
          createIfMissing: { title: 'Fail', firstParagraph: 'Loudly' },
        }),
      /WasmLocalDocSession\.initialize_page is required for createIfMissing/
    );
    assert.equal(noInitInstances[0]?.freed, 1);
    noInitHost.dispose();
  }

  {
    const rebuildThrowInstances = [];
    let ctorCalls = 0;
    class SecondCtorThrowsWasmSession {
      constructor(docId, clientId) {
        ctorCalls += 1;
        if (ctorCalls === 2) {
          throw new Error('wasm-rebuild-oom');
        }
        this.docId = docId;
        this.clientId = clientId;
        this.freed = 0;
        rebuildThrowInstances.push(this);
      }
      initialize_page() {
        return new Uint8Array([1]);
      }
      free() {
        this.freed += 1;
      }
    }
    const loserThrowHost = await bootWebHost({
      win: {
        navigator: {},
        location: {
          href: 'https://app.affine.pro/workspace/ws-loser-throw/doc-init',
          assign() {},
          replace() {},
        },
        localStorage: safeFakeStorage,
      },
      doc: hostDoc,
      workspaceStorage: {
        workspaceId: 'ws-loser-throw',
        async getDocRaw() {
          return null;
        },
        async createDocIfMissing() {
          return {
            created: false,
            raw: {
              docId: 'loser-oom-doc',
              snapshot: null,
              updates: [new Uint8Array([2])],
            },
          };
        },
        async pushDocUpdate() {},
        async pushDocUpdatesBatch() {},
        close() {},
      },
      importModule: async () => ({
        WasmLocalDocSession: SecondCtorThrowsWasmSession,
        merge_updates_v1: updates => updates[0] || new Uint8Array(),
        extract_subdoc_ids: () => [],
      }),
    });
    await assert.rejects(
      () =>
        loserThrowHost.openDoc('loser-oom-doc', {
          createIfMissing: { title: 'Lost', firstParagraph: 'No Double Free' },
        }),
      /wasm-rebuild-oom/
    );
    assert.equal(
      rebuildThrowInstances[0]?.freed,
      1,
      'Speculative session must be freed exactly once even when winner hydration constructor throws'
    );
    loserThrowHost.dispose();
  }

  // 6. Idempotent session.dispose() + host.dispose() never double-free Wasm session,
  //    CSPRNG 32-bit clientIds are generated, and missing documents return null without leaking Wasm.
  assert.ok(
    Number.isInteger(createdSessions[0].clientId) &&
      createdSessions[0].clientId >= 1 &&
      createdSessions[0].clientId <= 0xffffffff
  );
  rawResolvers.set('doc-missing', async () => null);
  const missingDocRes = await host.openDoc('doc-missing');
  assert.equal(missingDocRes, null);
  const missingWasm = createdSessions.find(s => s.docId === 'doc-missing');
  assert.equal(missingWasm?.freed, 1);

  // Verify getSnapshot() returns a defensive clone so caller mutation cannot poison cache.
  const snapCopy = restoredFast.getSnapshot();
  snapCopy.paragraphs.push('mutated-by-caller');
  assert.ok(
    !restoredFast.getSnapshot().paragraphs.includes('mutated-by-caller'),
    'getSnapshot must isolate cached snapshot from caller mutation'
  );

  fastSession.dispose();
  fastSession.dispose();
  host.dispose();
  const fastWasm = createdSessions.find(s => s.docId === 'doc-fast');
  assert.equal(fastWasm?.freed, 1);
});

void test('default-app-entry distinguishes canvas clear from openDoc failure and null openDoc result', async () => {
  const prevWin = globalThis.window;
  const prevHost = globalThis.__AFFINE_WEB_HOST__;
  const prevDoc = globalThis.document;
  const runCase = async (tag, openDocImpl) => {
    const drawnText = [];
    const fake2dCtx = {
      fillStyle: '',
      font: '',
      setTransform() {},
      save() {},
      restore() {},
      fillRect() {},
      clearRect() {},
      drawImage() {},
      fillText(text) {
        drawnText.push(String(text));
      },
      measureText(text) {
        return { width: String(text).length * 8 };
      },
    };
    const fakeCanvas = {
      id: 'app-canvas',
      width: 390,
      height: 844,
      getContext(kind) {
        return kind === '2d' ? fake2dCtx : null;
      },
      addEventListener() {},
      removeEventListener() {},
      getBoundingClientRect() {
        return { left: 0, top: 0, width: 390, height: 844 };
      },
    };
    let firstFrameReadyCalled = false;
    const mockHost = {
      canvas: fakeCanvas,
      workspaceBound: true,
      activeDocId: `doc-${tag}`,
      onDispose() {},
      bindCanvas() {},
      setGraphicsRecoveryHooks() {},
      setDocumentRenderHook() {},
      setSelectionOverlayActive() {},
      markFirstFrameReady() {
        firstFrameReadyCalled = true;
      },
      openDoc: openDocImpl,
    };
    globalThis.document = {
      createElement(elTag) {
        return elTag === 'canvas'
          ? { width: 390, height: 844, getContext: () => fake2dCtx }
          : {};
      },
    };
    globalThis.window = {
      __AFFINE_WEB_HOST__: mockHost,
      location: { search: '' },
      devicePixelRatio: 1,
      innerWidth: 390,
      innerHeight: 844,
      addEventListener() {},
      removeEventListener() {},
    };
    globalThis.__AFFINE_WEB_HOST__ = mockHost;
    const entry = await import(`../src/default-app-entry.js?case=${tag}`);
    return { entry, drawnText, firstFrameReadyCalled };
  };

  try {
    const errCase = await runCase('broken', async () => {
      throw new Error('corrupt-idb-payload');
    });
    assert.equal(errCase.entry.defaultAppEntryCanvasReady, true);
    assert.equal(errCase.firstFrameReadyCalled, true);
    assert.equal(errCase.entry.defaultAppEntryReady, false);
    assert.match(
      errCase.entry.defaultAppEntryDocError?.message ?? '',
      /corrupt-idb-payload/
    );
    assert.ok(
      errCase.drawnText.some(t => t.includes('doc-broken')) &&
        errCase.drawnText.some(t => t.includes('corrupt-idb-payload')),
      `expected error scene on canvas, got ${JSON.stringify(errCase.drawnText)}`
    );

    const nullCase = await runCase('missing', async () => null);
    assert.equal(nullCase.entry.defaultAppEntryCanvasReady, true);
    assert.equal(nullCase.firstFrameReadyCalled, true);
    assert.equal(nullCase.entry.defaultAppEntryDocError, null);
    assert.equal(nullCase.entry.defaultAppEntryReady, false);
  } finally {
    globalThis.window = prevWin;
    globalThis.__AFFINE_WEB_HOST__ = prevHost;
    globalThis.document = prevDoc;
  }
});

void test('pdf client resolves 100 concurrent documents within maxOpen 8 and trims idle known entries on settle', async () => {
  /** @type {Set<(ev: { data: any }) => void>} */
  const listeners = new Set();
  const openIds = new Set();
  let maxOpen = 0;
  let openCalls = 0;
  const emit = data => {
    for (const fn of listeners) fn({ data });
  };
  const client = createPdfPreviewClient({
    workerLoader: {
      loadWorker: () => ({
        postMessage(msg) {
          if (msg.op === 'pdf_open') {
            openCalls += 1;
            openIds.add(msg.docId);
            if (openIds.size > maxOpen) {
              maxOpen = openIds.size;
            }
            const pageCount = msg.pdfBytes[0] + msg.pdfBytes[1] * 256;
            setImmediate(() => {
              emit({ id: msg.id, ok: true, result: { pageCount } });
            });
          } else if (msg.op === 'pdf_close') {
            openIds.delete(msg.docId);
            setImmediate(() => {
              emit({ id: msg.id, ok: true, result: {} });
            });
          }
        },
        addEventListener(type, fn) {
          if (type === 'message') listeners.add(fn);
        },
        removeEventListener(type, fn) {
          if (type === 'message') listeners.delete(fn);
        },
        terminate() {},
      }),
    },
  });

  try {
    const payloads = Array.from({ length: 100 }, (_, i) => {
      const expected = i + 1;
      return Uint8Array.of(expected & 0xff, expected >> 8);
    });
    const requests = payloads.map((pdfBytes, i) =>
      client.getPageCount({ docKey: `doc-${i}`, pdfBytes })
    );
    const counts = await Promise.all(requests);
    assert.equal(counts.length, 100);
    assert.deepEqual(
      counts,
      Array.from({ length: 100 }, (_, i) => i + 1)
    );
    assert.ok(
      maxOpen <= 8,
      `expected at most 8 concurrent open docs, saw ${maxOpen}`
    );
    assert.equal(client.getStats().openDocs, 8);
    assert.equal(openCalls, 100);

    // Idle known entries above 64 were already pruned on settle: oldest doc-0 reopens,
    // while recent doc-99 hits cache with zero extra opens.
    assert.equal(
      await client.getPageCount({ docKey: 'doc-99', pdfBytes: payloads[99] }),
      100
    );
    assert.equal(openCalls, 100);
    assert.equal(
      await client.getPageCount({ docKey: 'doc-0', pdfBytes: payloads[0] }),
      1
    );
    assert.equal(openCalls, 101);
  } finally {
    client.dispose();
  }
});

void test('pdf client rejects waiting opens immediately on byte change and dispose', async () => {
  const client = createPdfPreviewClient({
    workerLoader: {
      loadWorker: () => ({
        postMessage() {},
        addEventListener() {},
        removeEventListener() {},
        terminate() {},
      }),
    },
  });

  const active = Array.from({ length: 8 }, (_, i) =>
    client.getPageCount({ docKey: `busy-${i}`, pdfBytes: Uint8Array.of(i + 1) })
  );
  const waitingV1 = client.getPageCount({
    docKey: 'wait-change',
    pdfBytes: Uint8Array.of(10, 1),
  });
  const waitingOther = client.getPageCount({
    docKey: 'wait-dispose',
    pdfBytes: Uint8Array.of(11, 1),
  });

  // Replacing bytes while all 8 slots stay busy rejects the old waiter right away.
  const waitingV2 = client.getPageCount({
    docKey: 'wait-change',
    pdfBytes: Uint8Array.of(10, 2),
  });
  await assert.rejects(
    waitingV1,
    /PDF bytes changed before the document opened/
  );

  // Disposing while slots stay busy rejects all remaining waiters right away.
  client.dispose();
  await assert.rejects(waitingV2, /PDF preview client is disposed/);
  await assert.rejects(waitingOther, /PDF preview client is disposed/);
  await Promise.allSettled(active);
});

void test('pdf client recovers after transient 503 worker wasm fetch failure for the same docKey and bytes', async () => {
  const encodeSection = (id, body) => [id, body.length, ...body];
  const encodeExport = (name, kind, idx) => {
    const nb = [...Buffer.from(name, 'utf8')];
    return [nb.length, ...nb, kind, idx];
  };
  const pdfWorkerWasm = new Uint8Array([
    0x00,
    0x61,
    0x73,
    0x6d,
    0x01,
    0x00,
    0x00,
    0x00,
    ...encodeSection(1, [2, 0x60, 1, 0x7f, 1, 0x7f, 0x60, 0, 1, 0x7f]),
    ...encodeSection(3, [3, 0, 1, 1]),
    ...encodeSection(5, [1, 0x00, 1]),
    ...encodeSection(7, [
      4,
      ...encodeExport('memory', 0x02, 0),
      ...encodeExport('prepare', 0x00, 0),
      ...encodeExport('invoke', 0x00, 1),
      ...encodeExport('output_ptr', 0x00, 2),
    ]),
    ...encodeSection(
      10,
      [
        3, 4, 0, 0x41, 0x10, 0x0b, 4, 0, 0x41, 0x05, 0x0b, 5, 0, 0x41, 0x80,
        0x08, 0x0b,
      ]
    ),
    ...encodeSection(11, [1, 0x00, 0x41, 0x80, 0x08, 0x0b, 5, 1, 5, 0, 0, 0]),
  ]);

  const origAdd = globalThis.addEventListener;
  const origPost = globalThis.postMessage;
  const origFetch = globalThis.fetch;
  const origWasmUrl = globalThis.AFFINE_WORKER_WASM_URL;

  /** @type {Set<(ev: { data: any }) => void>} */
  const workerHandlers = new Set();
  /** @type {Set<(ev: { data: any }) => void>} */
  const clientListeners = new Set();
  let fetchCalls = 0;

  globalThis.AFFINE_WORKER_WASM_URL = 'https://app.affine.test/pdf-worker.wasm';
  globalThis.addEventListener = (type, fn) => {
    if (type === 'message') workerHandlers.add(fn);
  };
  globalThis.postMessage = data => {
    for (const fn of clientListeners) fn({ data });
  };
  globalThis.fetch = async () => {
    fetchCalls += 1;
    if (fetchCalls === 1) {
      return /** @type {any} */ ({ ok: false, status: 503 });
    }
    return /** @type {any} */ ({
      ok: true,
      status: 200,
      arrayBuffer: async () => pdfWorkerWasm.slice().buffer,
    });
  };

  let client;
  try {
    startPreviewWorker('pdf');
    const inProcessWorker = {
      postMessage(msg) {
        for (const fn of workerHandlers) {
          void fn({ data: msg });
        }
      },
      addEventListener(type, fn) {
        if (type === 'message') clientListeners.add(fn);
      },
      removeEventListener(type, fn) {
        if (type === 'message') clientListeners.delete(fn);
      },
      terminate() {},
    };
    client = createPdfPreviewClient({
      workerLoader: {
        loadWorker: () => inProcessWorker,
      },
    });

    const pdfBytes = new Uint8Array([37, 80, 68, 70, 45, 49, 46, 52]);
    await assert.rejects(client.getPageCount({ docKey: 'A', pdfBytes }), /503/);
    assert.equal(fetchCalls, 1);

    // After the network recovers to 200, retrying the exact same docKey and bytes succeeds.
    const pageCount = await client.getPageCount({ docKey: 'A', pdfBytes });
    assert.equal(pageCount, 5);
    assert.equal(fetchCalls, 2);
  } finally {
    client?.dispose();
    globalThis.addEventListener = origAdd;
    globalThis.postMessage = origPost;
    globalThis.fetch = origFetch;
    if (origWasmUrl === undefined) {
      delete globalThis.AFFINE_WORKER_WASM_URL;
    } else {
      globalThis.AFFINE_WORKER_WASM_URL = origWasmUrl;
    }
  }
});

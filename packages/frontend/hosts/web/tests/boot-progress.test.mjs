import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

import { startDesktop } from '../desktop/start.js';
import { stageCanaryDualShell } from '../scripts/stage-canary-dual-shell.mjs';
import {
  DESKTOP_THEME_INIT_HASH,
  DESKTOP_THEME_INIT_SCRIPT,
  verifyZeroThirdPartyJs,
} from '../scripts/verify-zero-third-party-js.mjs';
import {
  createBootOverlay,
  createDownloadTracker,
  DESKTOP_THEME_KEY,
  fetchTrackedFont,
  fetchTrackedWasm,
  resolveDesktopWasmUrl,
} from '../src/boot-progress.js';

const desktopHtmlUrl = new URL('../desktop/index.html', import.meta.url);

function resolveExpectedBootTheme(env) {
  let stored = null;
  try {
    stored = env.localStorage?.getItem?.(DESKTOP_THEME_KEY) ?? null;
  } catch {
    stored = null;
  }
  let preference;
  if (stored === 'light' || stored === 'dark' || stored === 'system') {
    preference = stored;
  } else {
    const query = new URLSearchParams(env.location?.search || '').get('theme');
    preference = query === 'light' || query === 'dark' ? query : 'system';
  }
  if (preference === 'system') {
    return env.matchMedia?.('(prefers-color-scheme: dark)')?.matches
      ? 'dark'
      : 'light';
  }
  return preference;
}

function makeFakeBootDom() {
  const attrs = new Map();
  const barAttrs = new Map();
  const msgAttrs = new Map();
  const listeners = new Map();
  let removed = false;
  let messageWrites = 0;
  let ariaWrites = 0;
  let transformWrites = 0;
  let messageText = '';
  let fillTransform = '';

  const fill = {
    style: {
      get transform() {
        return fillTransform;
      },
      set transform(value) {
        transformWrites += 1;
        fillTransform = value;
      },
    },
  };
  const bar = {
    setAttribute(k, v) {
      ariaWrites += 1;
      barAttrs.set(k, v);
    },
    removeAttribute(k) {
      ariaWrites += 1;
      barAttrs.delete(k);
    },
    getAttribute(k) {
      return barAttrs.get(k) ?? null;
    },
  };
  const message = {
    get textContent() {
      return messageText;
    },
    set textContent(value) {
      messageWrites += 1;
      messageText = value;
    },
    setAttribute(k, v) {
      msgAttrs.set(k, v);
    },
    getAttribute(k) {
      return msgAttrs.get(k) ?? null;
    },
  };
  const boot = {
    dataset: { state: 'loading', progress: 'indeterminate' },
    querySelector(sel) {
      if (sel === '.boot-progress') return bar;
      if (sel === '.boot-progress-fill') return fill;
      return null;
    },
    addEventListener(type, fn) {
      const list = listeners.get(type) ?? [];
      list.push(fn);
      listeners.set(type, list);
    },
    removeEventListener(type, fn) {
      const list = listeners.get(type) ?? [];
      listeners.set(
        type,
        list.filter(item => item !== fn)
      );
    },
    dispatchTransitionEnd() {
      const fns = Array.from(listeners.get('transitionend') ?? []);
      for (const fn of fns) {
        fn({ target: boot });
      }
    },
    remove() {
      removed = true;
    },
    setAttribute(k, v) {
      attrs.set(k, v);
    },
    get isRemoved() {
      return removed;
    },
  };
  const doc = {
    getElementById(id) {
      if (id === 'boot') return removed ? null : boot;
      if (id === 'boot-message') return removed ? null : message;
      return null;
    },
  };
  return {
    doc,
    boot,
    bar,
    fill,
    message,
    getCounts: () => ({ messageWrites, ariaWrites, transformWrites }),
  };
}

function makeChunkedStream(chunks) {
  return new ReadableStream({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(chunk);
      }
      controller.close();
    },
  });
}

function makeWasm(exportsList) {
  const encodeUleb = n => {
    const out = [];
    let v = n >>> 0;
    do {
      let b = v & 0x7f;
      v >>>= 7;
      if (v !== 0) b |= 0x80;
      out.push(b);
    } while (v !== 0);
    return out;
  };
  const encodeStr = s => {
    const bytes = Buffer.from(s, 'utf8');
    return [...encodeUleb(bytes.length), ...bytes];
  };
  const section = (id, body) => [id, ...encodeUleb(body.length), ...body];
  const fnNames = exportsList.filter(name => name !== 'memory');
  const typeSec = section(1, [...encodeUleb(1), 0x60, 0, 0]);
  const funcSec = section(3, [
    ...encodeUleb(fnNames.length),
    ...fnNames.map(() => 0),
  ]);
  const memSec = section(5, [1, 0, 1]);
  const exportEntries = [];
  let fnIdx = 0;
  for (const name of exportsList) {
    if (name === 'memory') {
      exportEntries.push(...encodeStr('memory'), 0x02, 0);
    } else {
      exportEntries.push(...encodeStr(name), 0x00, ...encodeUleb(fnIdx++));
    }
  }
  const expSec = section(7, [
    ...encodeUleb(exportsList.length),
    ...exportEntries,
  ]);
  const codeSec = section(10, [
    ...encodeUleb(fnNames.length),
    ...fnNames.flatMap(() => [2, 0, 0x0b]),
  ]);
  const pad = Buffer.alloc(11 * 1024, 0x00);
  const customSec = section(0, [...encodeStr('pad'), ...pad]);
  return Buffer.from([
    0x00,
    0x61,
    0x73,
    0x6d,
    0x01,
    0x00,
    0x00,
    0x00,
    ...typeSec,
    ...funcSec,
    ...memSec,
    ...expSec,
    ...codeSec,
    ...customSec,
  ]);
}

void test('desktop inline theme script matches start.js precedence and survives storage errors', () => {
  const cases = [
    {
      name: 'localStorage dark overrides query light and system light',
      stored: 'dark',
      search: '?theme=light',
      prefersDark: false,
      expected: 'dark',
    },
    {
      name: 'localStorage light overrides query dark and system dark',
      stored: 'light',
      search: '?theme=dark',
      prefersDark: true,
      expected: 'light',
    },
    {
      name: 'valid localStorage system takes precedence over query dark',
      stored: 'system',
      search: '?theme=dark',
      prefersDark: false,
      expected: 'light',
    },
    {
      name: 'valid localStorage system resolves dark when prefers-color-scheme is dark',
      stored: 'system',
      search: '?theme=light',
      prefersDark: true,
      expected: 'dark',
    },
    {
      name: 'invalid localStorage falls back to URL query theme',
      stored: 'sepia',
      search: '?theme=dark',
      prefersDark: false,
      expected: 'dark',
    },
    {
      name: 'missing localStorage uses URL query light over system dark',
      stored: null,
      search: '?theme=light',
      prefersDark: true,
      expected: 'light',
    },
    {
      name: 'storage throw falls back to URL query then matchMedia',
      storedThrows: true,
      search: '',
      prefersDark: true,
      expected: 'dark',
    },
    {
      name: 'storage throw with query dark resolves dark',
      storedThrows: true,
      search: '?theme=dark',
      prefersDark: false,
      expected: 'dark',
    },
  ];

  for (const tc of cases) {
    const localStorage = tc.storedThrows
      ? {
          getItem() {
            throw new Error('SecurityError');
          },
        }
      : {
          getItem: key => (key === DESKTOP_THEME_KEY ? tc.stored : null),
        };
    const env = {
      localStorage,
      location: { search: tc.search },
      matchMedia: () => ({ matches: tc.prefersDark }),
      URLSearchParams,
      document: { documentElement: { dataset: {} } },
    };
    assert.equal(resolveExpectedBootTheme(env), tc.expected, tc.name);
    runInNewContext(DESKTOP_THEME_INIT_SCRIPT, env);
    assert.equal(
      env.document.documentElement.dataset.theme,
      tc.expected,
      `${tc.name} (inline script)`
    );
  }
});

void test('CSP static gate accepts exact desktop theme script and rejects 1-byte tampering in source and staged HTML', async t => {
  const root = await mkdtemp(join(tmpdir(), 'affine-theme-csp-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const webRoot = join(root, 'web');
  const stageDir = join(root, 'stage');
  await mkdir(join(webRoot, 'desktop'), { recursive: true });
  await mkdir(join(stageDir, 'desktop'), { recursive: true });

  const mobileHtml = await readFile(
    new URL('../index.html', import.meta.url),
    'utf8'
  );
  const desktopHtml = await readFile(desktopHtmlUrl, 'utf8');
  await writeFile(join(webRoot, 'index.html'), mobileHtml);
  await writeFile(join(webRoot, 'desktop/index.html'), desktopHtml);
  await writeFile(join(stageDir, 'desktop/index.html'), desktopHtml);

  const okReport = verifyZeroThirdPartyJs({
    webRoot,
    hostsRoot: webRoot,
    stageDir,
  });
  assert.equal(okReport.ok, true, okReport.violations.join('\n'));

  const tamperedScript = desktopHtml.replace(
    DESKTOP_THEME_INIT_SCRIPT,
    DESKTOP_THEME_INIT_SCRIPT + ' '
  );
  await writeFile(join(webRoot, 'desktop/index.html'), tamperedScript);
  const srcTampered = verifyZeroThirdPartyJs({
    webRoot,
    hostsRoot: webRoot,
    stageDir,
  });
  assert.equal(srcTampered.ok, false);
  assert.ok(
    srcTampered.violations.some(v =>
      v.includes('desktop/index.html: inline executable script is forbidden')
    ),
    srcTampered.violations.join('\n')
  );

  await writeFile(join(webRoot, 'desktop/index.html'), desktopHtml);
  await writeFile(join(stageDir, 'desktop/index.html'), tamperedScript);
  const stagedTampered = verifyZeroThirdPartyJs({
    webRoot,
    hostsRoot: webRoot,
    stageDir,
  });
  assert.equal(stagedTampered.ok, false);
  assert.ok(
    stagedTampered.violations.some(v =>
      v.includes(
        'staged:desktop/index.html: inline executable script is forbidden'
      )
    ),
    stagedTampered.violations.join('\n')
  );

  await writeFile(join(stageDir, 'desktop/index.html'), desktopHtml);
  await writeFile(
    join(webRoot, 'desktop/index.html'),
    desktopHtml.replace(` ${DESKTOP_THEME_INIT_HASH}`, '')
  );
  const missingHash = verifyZeroThirdPartyJs({
    webRoot,
    hostsRoot: webRoot,
  });
  assert.equal(missingHash.ok, false);
  assert.ok(
    missingHash.violations.some(v =>
      v.includes(
        `desktop/index.html: CSP script-src must include ${DESKTOP_THEME_INIT_HASH}`
      )
    ),
    missingHash.violations.join('\n')
  );
});

void test('fetchTrackedWasm streams through TransformStream, strips Content-Encoding/Length, and falls back to bytes for non-wasm MIME', async () => {
  const { doc, boot, bar, message } = makeFakeBootDom();
  const overlay = createBootOverlay(doc);
  const tracker = createDownloadTracker({
    overlay,
    resourceIds: ['wasm:/pkg/a.wasm', 'font:/f.ttf'],
    expectedBytesById: { 'wasm:/pkg/a.wasm': 100, 'font:/f.ttf': 100 },
  });

  const wasmChunks = [new Uint8Array(40).fill(1), new Uint8Array(60).fill(2)];
  const fetched = await fetchTrackedWasm('/pkg/a.wasm', {
    tracker,
    expectedRawBytes: 100,
    resourceId: 'wasm:/pkg/a.wasm',
    fetchImpl: async () => ({
      ok: true,
      status: 200,
      statusText: 'OK',
      headers: new Headers({
        'Content-Type': 'application/wasm; charset=binary',
        'Content-Encoding': 'br',
        'Content-Length': '32',
      }),
      body: makeChunkedStream(wasmChunks),
    }),
  });

  assert.equal(fetched.kind, 'response');
  assert.equal(fetched.input.headers.get('content-type'), 'application/wasm');
  assert.equal(fetched.input.headers.get('content-encoding'), null);
  assert.equal(fetched.input.headers.get('content-length'), null);

  const drained = new Uint8Array(await fetched.input.arrayBuffer());
  assert.equal(drained.byteLength, 100);
  assert.equal(boot.dataset.progress, 'determinate');
  assert.equal(bar.getAttribute('aria-valuenow'), '50');
  assert.equal(message.textContent, '50%');

  let finishCalls = 0;
  const origFinish = tracker.finish.bind(tracker);
  const wrappedTracker = {
    ...tracker,
    finish(id, finalBytes) {
      finishCalls += 1;
      origFinish(id, finalBytes);
    },
  };
  const fontBytes = await fetchTrackedFont('/f.ttf', {
    tracker: wrappedTracker,
    expectedRawBytes: 100,
    resourceId: 'font:/f.ttf',
    fetchImpl: async () => ({
      ok: true,
      status: 200,
      headers: new Headers({
        'Content-Type': 'font/ttf',
        'Content-Length': '100',
      }),
      body: makeChunkedStream([new Uint8Array(100).fill(7)]),
    }),
  });
  assert.equal(fontBytes.byteLength, 100);
  assert.equal(finishCalls, 1);
  assert.equal(boot.dataset.state, 'starting');
  assert.equal(message.textContent, 'Starting...');

  let arrayBufferCalls = 0;
  const fallback = await fetchTrackedWasm('/pkg/b.wasm', {
    fetchImpl: async () => ({
      ok: true,
      status: 200,
      headers: new Headers({ 'Content-Type': 'application/octet-stream' }),
      body: makeChunkedStream([new Uint8Array(8)]),
      async arrayBuffer() {
        arrayBufferCalls += 1;
        return new Uint8Array([9, 8, 7, 6]).buffer;
      },
    }),
  });
  assert.equal(fallback.kind, 'bytes');
  assert.equal(arrayBufferCalls, 1);
  assert.deepEqual([...fallback.input], [9, 8, 7, 6]);
});

void test('compressed response without manifest rawBytes or overflow switches to indeterminate, clears inline transform, and skips redundant DOM writes', async () => {
  {
    const { doc, boot, bar, fill, message, getCounts } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    overlay.setProgress(30, 100);
    assert.equal(fill.style.transform, 'scaleX(0.3)');
    const countsAfterFirst = getCounts();
    // Same percentage should skip redundant DOM writes.
    overlay.setProgress(30, 100);
    assert.deepEqual(getCounts(), countsAfterFirst);

    // Switching to indeterminate must clear inline scaleX transform.
    overlay.setProgress(30, 0, { indeterminate: true });
    assert.equal(boot.dataset.progress, 'indeterminate');
    assert.equal(fill.style.transform, '');
    assert.equal(bar.getAttribute('aria-valuenow'), null);
    assert.equal(message.textContent, '');
  }

  {
    const { doc, boot, bar, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    const tracker = createDownloadTracker({
      overlay,
      resourceIds: ['wasm:/pkg/a.wasm'],
    });
    const fetched = await fetchTrackedWasm('/pkg/a.wasm', {
      tracker,
      resourceId: 'wasm:/pkg/a.wasm',
      fetchImpl: async () => ({
        ok: true,
        status: 200,
        headers: new Headers({
          'Content-Type': 'application/wasm',
          'Content-Encoding': 'br',
          'Content-Length': '20',
        }),
        body: makeChunkedStream([new Uint8Array(80)]),
      }),
    });
    const reader = fetched.input.body.getReader();
    await reader.read();
    assert.equal(boot.dataset.progress, 'indeterminate');
    assert.equal(bar.getAttribute('aria-valuenow'), null);
    assert.equal(message.textContent, '');
    await reader.read();
    assert.equal(boot.dataset.state, 'starting');
    assert.equal(message.textContent, 'Starting...');
  }

  {
    const { doc, boot, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    const tracker = createDownloadTracker({
      overlay,
      resourceIds: ['wasm:/pkg/a.wasm', 'font:/f.ttf'],
      expectedBytesById: { 'font:/f.ttf': 100 },
    });
    tracker.onResponse('wasm:/pkg/a.wasm', {
      headers: new Headers({ 'Content-Length': '100' }),
    });
    tracker.addBytes('wasm:/pkg/a.wasm', 60);
    assert.equal(boot.dataset.progress, 'determinate');
    assert.equal(message.textContent, '30%');
  }

  {
    const { doc, boot, bar, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    const tracker = createDownloadTracker({
      overlay,
      resourceIds: ['wasm:/pkg/a.wasm'],
      expectedBytesById: { 'wasm:/pkg/a.wasm': 50 },
    });
    tracker.addBytes('wasm:/pkg/a.wasm', 80);
    assert.equal(boot.dataset.progress, 'indeterminate');
    assert.equal(bar.getAttribute('aria-valuenow'), null);
    assert.equal(message.textContent, '');
  }
});

void test('WebGPU 100% Starting -> ui:graphics-failed -> WebGL2 fallback resets to indeterminate and never shows fake 100%', () => {
  const { doc, boot, bar, fill, message } = makeFakeBootDom();
  const overlay = createBootOverlay(doc);

  const webgpuTracker = createDownloadTracker({
    overlay,
    resourceIds: ['wasm:gpu'],
    expectedBytesById: { 'wasm:gpu': 100 },
  });
  webgpuTracker.addBytes('wasm:gpu', 100);
  webgpuTracker.finish('wasm:gpu', 100);
  assert.equal(boot.dataset.state, 'starting');
  assert.equal(message.textContent, 'Starting...');
  assert.equal(bar.getAttribute('aria-valuenow'), '100');

  // WebGPU graphics init fails -> cancel stale tracker and call beginFallback().
  webgpuTracker.cancel();
  overlay.beginFallback();
  assert.equal(boot.dataset.state, 'loading');
  assert.equal(boot.dataset.progress, 'indeterminate');
  assert.equal(bar.getAttribute('aria-valuenow'), null);
  assert.equal(fill.style.transform, '');
  assert.equal(message.textContent, '');

  // Stale WebGPU updates after cancel are ignored.
  webgpuTracker.addBytes('wasm:gpu', 50);
  assert.equal(boot.dataset.progress, 'indeterminate');
  assert.equal(message.textContent, '');

  // WebGL2 fallback download starts at 0 bytes -> stays indeterminate, never fake 100%.
  const webglTracker = createDownloadTracker({
    overlay,
    resourceIds: ['wasm:gl'],
    expectedBytesById: { 'wasm:gl': 100 },
  });
  webglTracker.onResponse('wasm:gl', {
    headers: new Headers({ 'Content-Length': '100' }),
  });
  assert.equal(boot.dataset.progress, 'indeterminate');
  assert.equal(bar.getAttribute('aria-valuenow'), null);
  assert.notEqual(message.textContent, '100%');

  webglTracker.addBytes('wasm:gl', 40);
  assert.equal(boot.dataset.progress, 'indeterminate');
  assert.notEqual(message.textContent, '100%');

  // Completing WebGL2 download transitions cleanly to Starting...
  webglTracker.finish('wasm:gl', 100);
  assert.equal(boot.dataset.state, 'starting');
  assert.equal(message.textContent, 'Starting...');
});

void test('boot overlay waits 2x rAF before fading out, respects reduced motion, hides on OAuth, and shows alert errors in place', async () => {
  {
    const { doc, boot } = makeFakeBootDom();
    const frames = [];
    const overlay = createBootOverlay(doc, {
      requestAnimationFrame: cb => frames.push(cb),
      matchMedia: () => ({ matches: false }),
    });
    const done = overlay.dismissAfterFirstFrame();
    assert.equal(frames.length, 1);
    assert.equal(boot.dataset.state, 'loading');
    frames.shift()();
    assert.equal(frames.length, 1);
    assert.equal(boot.dataset.state, 'loading');
    frames.shift()();
    assert.equal(boot.dataset.state, 'ready');
    assert.equal(boot.isRemoved, false);
    boot.dispatchTransitionEnd();
    await done;
    assert.equal(boot.isRemoved, true);
  }

  {
    const { doc, boot } = makeFakeBootDom();
    const frames = [];
    const overlay = createBootOverlay(doc, {
      requestAnimationFrame: cb => frames.push(cb),
      matchMedia: q => ({ matches: q.includes('prefers-reduced-motion') }),
    });
    const done = overlay.dismissAfterFirstFrame();
    frames.shift()();
    frames.shift()();
    await done;
    assert.equal(boot.isRemoved, true);
  }

  {
    const { doc, boot } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    overlay.hideImmediate();
    assert.equal(boot.isRemoved, true);
  }

  {
    const { doc, boot, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    assert.equal(overlay.showError('WebGL2 unavailable'), true);
    assert.equal(boot.dataset.state, 'error');
    assert.equal(message.getAttribute('role'), 'alert');
    assert.equal(message.textContent, 'WebGL2 unavailable');
  }
});

void test('resolveDesktopWasmUrl never guesses hashed wasm names when JS hash differs from Wasm hash', () => {
  assert.equal(
    resolveDesktopWasmUrl('/pkg/affine_desktop.js', null, 'webgpu'),
    '/pkg/affine_desktop_bg.wasm'
  );
  assert.equal(
    resolveDesktopWasmUrl('/pkg/affine_desktop_webgl.js', null, 'webgl'),
    '/pkg/affine_desktop_webgl_bg.wasm'
  );
  // Hashed JS without explicit manifest.wasm must return null (Go publisher uses distinct JS/Wasm hashes).
  assert.equal(
    resolveDesktopWasmUrl(
      '/pkg/desktop/affine_desktop.aaaaaaaaaaaa.js',
      null,
      'webgpu'
    ),
    null
  );
  assert.equal(
    resolveDesktopWasmUrl(
      '/pkg/desktop/affine_desktop_webgl.aaaaaaaaaaaa.js',
      {},
      'webgl'
    ),
    null
  );
  // Explicit manifest.wasm with distinct Wasm hash is honored.
  assert.equal(
    resolveDesktopWasmUrl(
      '/pkg/desktop/affine_desktop.aaaaaaaaaaaa.js',
      { wasm: { webgpu: '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm' } },
      'webgpu'
    ),
    '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'
  );
});

void test('startDesktop handles distinct JS/Wasm hashes with explicit manifest.wasm or legacy glue fallback', async () => {
  // (a) Explicit manifest.wasm (Wasm hash != JS hash) streams and tracks exact bytes.
  {
    const { doc, boot, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    const wasmUrl = resolveDesktopWasmUrl(
      '/pkg/desktop/affine_desktop.aaaaaaaaaaaa.js',
      { wasm: { webgpu: '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm' } },
      'webgpu'
    );
    assert.equal(wasmUrl, '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm');
    const tracker = createDownloadTracker({
      overlay,
      resourceIds: [`wasm:${wasmUrl}`, 'font:/f.ttf'],
      expectedBytesById: { [`wasm:${wasmUrl}`]: 100, 'font:/f.ttf': 100 },
    });
    const fetchedUrls = [];
    let receivedModuleArg;
    const wasm = {
      default: async arg => {
        receivedModuleArg = arg;
        await arg.module_or_path.arrayBuffer();
      },
      register_web_desktop_font: () => {},
      web_desktop_workspace_ids: () => [],
      wasm_desktop_main: () => {},
    };
    await startDesktop(
      wasm,
      ['/f.ttf'],
      '',
      false,
      { registerFont: () => {} },
      async () => null,
      null,
      {
        fetch: async url => {
          fetchedUrls.push(url);
          if (url === wasmUrl) {
            return {
              ok: true,
              status: 200,
              statusText: 'OK',
              headers: new Headers({
                'Content-Type': 'application/wasm',
                'Content-Length': '100',
              }),
              body: makeChunkedStream([new Uint8Array(100)]),
            };
          }
          return {
            ok: true,
            status: 200,
            headers: new Headers({
              'Content-Type': 'font/ttf',
              'Content-Length': '100',
            }),
            body: makeChunkedStream([new Uint8Array(100)]),
          };
        },
      },
      {
        wasmUrl,
        wasmResourceId: `wasm:${wasmUrl}`,
        wasmRawBytes: 100,
        fontRawBytes: { '/f.ttf': 100 },
        tracker,
      }
    );
    assert.deepEqual(fetchedUrls, [wasmUrl, '/f.ttf']);
    assert.ok(receivedModuleArg?.module_or_path instanceof Response);
    assert.equal(boot.dataset.state, 'starting');
    assert.equal(message.textContent, 'Starting...');
  }

  // (b) Legacy Go publisher (hashed JS, manifest omits wasm URL):
  // calls wasm.default() with no arguments and keeps indeterminate until wasm finishes.
  {
    const { doc, boot, bar, message } = makeFakeBootDom();
    const overlay = createBootOverlay(doc);
    const wasmUrl = resolveDesktopWasmUrl(
      '/pkg/desktop/affine_desktop.aaaaaaaaaaaa.js',
      {},
      'webgpu'
    );
    assert.equal(wasmUrl, null);
    const wasmResourceId = 'wasm:webgpu';
    const tracker = createDownloadTracker({
      overlay,
      resourceIds: [wasmResourceId, 'font:/f.ttf'],
      expectedBytesById: { 'font:/f.ttf': 100 },
    });
    tracker.markIndeterminate(wasmResourceId);

    let resolveFontFinished;
    const fontFinished = new Promise(resolve => {
      resolveFontFinished = resolve;
    });
    const origFinish = tracker.finish.bind(tracker);
    const wrappedTracker = {
      ...tracker,
      finish(id, finalBytes) {
        origFinish(id, finalBytes);
        if (id === 'font:/f.ttf') {
          resolveFontFinished();
        }
      },
    };

    let resolveWasmInit;
    const defaultCallArgs = [];
    const fetchedUrls = [];
    const wasm = {
      default: (...args) => {
        defaultCallArgs.push(args);
        return new Promise(resolve => {
          resolveWasmInit = resolve;
        });
      },
      register_web_desktop_font: () => {},
      web_desktop_workspace_ids: () => [],
      wasm_desktop_main: () => {},
    };

    const startPromise = startDesktop(
      wasm,
      ['/f.ttf'],
      '',
      false,
      { registerFont: () => {} },
      async () => null,
      null,
      {
        fetch: async url => {
          fetchedUrls.push(url);
          return {
            ok: true,
            status: 200,
            headers: new Headers({
              'Content-Type': 'font/ttf',
              'Content-Length': '100',
            }),
            body: makeChunkedStream([new Uint8Array(100)]),
          };
        },
      },
      {
        wasmUrl,
        wasmResourceId,
        wasmRawBytes: null,
        fontRawBytes: { '/f.ttf': 100 },
        tracker: wrappedTracker,
      }
    );

    // Wait deterministically until the font finishes while wasm.default() is still pending.
    await fontFinished;
    assert.deepEqual(fetchedUrls, ['/f.ttf']);
    assert.deepEqual(defaultCallArgs, [[]]);
    // Font finished, but Wasm is still pending -> must stay indeterminate, never 100% or Starting...
    assert.equal(boot.dataset.state, 'loading');
    assert.equal(boot.dataset.progress, 'indeterminate');
    assert.equal(bar.getAttribute('aria-valuenow'), null);
    assert.equal(message.textContent, '');

    resolveWasmInit();
    await startPromise;
    assert.equal(boot.dataset.state, 'starting');
    assert.equal(message.textContent, 'Starting...');
  }
});

void test('stageCanaryDualShell injects wasm URLs, wasmRawBytes, and fontRawBytes into desktop manifest and passes zero-third-party gate', async t => {
  const root = await mkdtemp(join(tmpdir(), 'affine-stage-raw-bytes-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const wasmDir = join(root, 'wasm');
  const pkgDir = join(wasmDir, 'pkg');
  const desktopSrcDir = join(root, 'desktop-src');
  const legacyDir = join(root, 'legacy');
  const outDir = join(root, 'out');
  await mkdir(pkgDir, { recursive: true });
  await mkdir(join(desktopSrcDir, 'desktop'), { recursive: true });
  await mkdir(join(desktopSrcDir, 'pkg/desktop'), { recursive: true });
  await mkdir(join(desktopSrcDir, 'assets/fonts'), { recursive: true });
  await mkdir(legacyDir, { recursive: true });

  await writeFile(
    join(legacyDir, 'index.html'),
    '<!doctype html><html></html>'
  );
  await writeFile(join(legacyDir, 'app.js'), 'export {};\n');
  await writeFile(
    join(legacyDir, 'assets-manifest.json'),
    '{"publicPath":"/mobile-legacy/","css":[],"js":["app.js"]}\n'
  );

  const workerWasm = makeWasm(['memory', 'prepare', 'invoke', 'output_ptr']);
  for (const kind of ['mermaid', 'math', 'typst', 'pdf']) {
    await writeFile(join(wasmDir, `${kind}.wasm`), workerWasm);
  }
  await writeFile(
    join(pkgDir, 'playground_bg.wasm'),
    makeWasm(['merge_updates_v1', 'extract_subdoc_ids'])
  );
  await writeFile(
    join(pkgDir, 'playground.js'),
    'export function merge_updates_v1() {}\nexport function extract_subdoc_ids() {}\n'
  );

  await writeFile(
    join(desktopSrcDir, 'desktop/index.html'),
    await readFile(desktopHtmlUrl, 'utf8')
  );
  const webgpuWasm = Buffer.alloc(12345, 0xaa);
  const webglWasm = Buffer.alloc(23456, 0xbb);
  const latinFont = Buffer.alloc(4321, 0xcc);
  await writeFile(
    join(desktopSrcDir, 'pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'),
    webgpuWasm
  );
  await writeFile(
    join(
      desktopSrcDir,
      'pkg/desktop/affine_desktop_webgl_bg.cccccccccccc.wasm'
    ),
    webglWasm
  );
  await writeFile(
    join(desktopSrcDir, 'assets/fonts/Inter-VariableFont_slnt,wght.ttf'),
    latinFont
  );

  stageCanaryDualShell({
    outDir,
    wasmDir,
    legacyDir,
    desktopDir: desktopSrcDir,
  });

  const stagedHtml = await readFile(join(outDir, 'desktop/index.html'), 'utf8');
  const manifest = JSON.parse(
    stagedHtml.match(
      /<script id="affine-desktop-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
  );
  assert.equal(
    manifest.wasm.webgpu,
    '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'
  );
  assert.equal(
    manifest.wasm.webgl,
    '/pkg/desktop/affine_desktop_webgl_bg.cccccccccccc.wasm'
  );
  assert.equal(manifest.wasmRawBytes.webgpu, 12345);
  assert.equal(manifest.wasmRawBytes.webgl, 23456);
  assert.equal(
    manifest.fontRawBytes['/assets/fonts/Inter-VariableFont_slnt,wght.ttf'],
    4321
  );

  const gate = verifyZeroThirdPartyJs({ stageDir: outDir });
  assert.equal(gate.ok, true, gate.violations.join('\n'));
});

void test('stageCanaryDualShell pairs desktop wasm strictly from current desktopSrcDir across reused outDir and skips ambiguous candidates', async t => {
  const root = await mkdtemp(join(tmpdir(), 'affine-stage-reused-out-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const wasmDir = join(root, 'wasm');
  const pkgDir = join(wasmDir, 'pkg');
  const legacyDir = join(root, 'legacy');
  const outDir = join(root, 'out');
  await mkdir(pkgDir, { recursive: true });
  await mkdir(legacyDir, { recursive: true });

  await writeFile(
    join(legacyDir, 'index.html'),
    '<!doctype html><html></html>'
  );
  await writeFile(join(legacyDir, 'app.js'), 'export {};\n');
  await writeFile(
    join(legacyDir, 'assets-manifest.json'),
    '{"publicPath":"/mobile-legacy/","css":[],"js":["app.js"]}\n'
  );

  const workerWasm = makeWasm(['memory', 'prepare', 'invoke', 'output_ptr']);
  for (const kind of ['mermaid', 'math', 'typst', 'pdf']) {
    await writeFile(join(wasmDir, `${kind}.wasm`), workerWasm);
  }
  await writeFile(
    join(pkgDir, 'playground_bg.wasm'),
    makeWasm(['merge_updates_v1', 'extract_subdoc_ids'])
  );
  await writeFile(
    join(pkgDir, 'playground.js'),
    'export function merge_updates_v1() {}\nexport function extract_subdoc_ids() {}\n'
  );

  const baseDesktopHtml = await readFile(desktopHtmlUrl, 'utf8');

  // Build A: unhashed /pkg/affine_desktop_bg.wasm written into outDir.
  const desktopSrcA = join(root, 'desktop-src-a');
  await mkdir(join(desktopSrcA, 'desktop'), { recursive: true });
  await mkdir(join(desktopSrcA, 'pkg'), { recursive: true });
  await writeFile(join(desktopSrcA, 'desktop/index.html'), baseDesktopHtml);
  await writeFile(
    join(desktopSrcA, 'pkg/affine_desktop_bg.wasm'),
    Buffer.alloc(11111, 0x11)
  );
  stageCanaryDualShell({
    outDir,
    wasmDir,
    legacyDir,
    desktopDir: desktopSrcA,
  });

  // Build B: reuses the SAME outDir with a fresh desktopSrcDir that only has a hashed wasm.
  const desktopSrcB = join(root, 'desktop-src-b');
  await mkdir(join(desktopSrcB, 'desktop'), { recursive: true });
  await mkdir(join(desktopSrcB, 'pkg/desktop'), { recursive: true });
  await writeFile(join(desktopSrcB, 'desktop/index.html'), baseDesktopHtml);
  await writeFile(
    join(desktopSrcB, 'pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'),
    Buffer.alloc(22222, 0x22)
  );
  stageCanaryDualShell({
    outDir,
    wasmDir,
    legacyDir,
    desktopDir: desktopSrcB,
  });

  const manifestB = JSON.parse(
    (await readFile(join(outDir, 'desktop/index.html'), 'utf8')).match(
      /<script id="affine-desktop-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
  );
  assert.equal(
    manifestB.wasm?.webgpu,
    '/pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'
  );
  assert.equal(manifestB.wasmRawBytes?.webgpu, 22222);

  // Build C: ambiguous desktopSrcDir with two webgpu wasm candidates -> omits webgpu URL & raw bytes.
  const desktopSrcC = join(root, 'desktop-src-c');
  await mkdir(join(desktopSrcC, 'desktop'), { recursive: true });
  await mkdir(join(desktopSrcC, 'pkg/desktop'), { recursive: true });
  await writeFile(join(desktopSrcC, 'desktop/index.html'), baseDesktopHtml);
  await writeFile(
    join(desktopSrcC, 'pkg/affine_desktop_bg.wasm'),
    Buffer.alloc(11111, 0x11)
  );
  await writeFile(
    join(desktopSrcC, 'pkg/desktop/affine_desktop_bg.bbbbbbbbbbbb.wasm'),
    Buffer.alloc(22222, 0x22)
  );
  stageCanaryDualShell({
    outDir,
    wasmDir,
    legacyDir,
    desktopDir: desktopSrcC,
  });

  const manifestC = JSON.parse(
    (await readFile(join(outDir, 'desktop/index.html'), 'utf8')).match(
      /<script id="affine-desktop-manifest" type="application\/json">([\s\S]*?)<\/script>/
    )[1]
  );
  assert.equal(manifestC.wasm?.webgpu, undefined);
  assert.equal(manifestC.wasmRawBytes?.webgpu, undefined);
});

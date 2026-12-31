#!/usr/bin/env node
// @ts-check

/**
 * Real-browser gate for the Web Desktop workspace store.
 *
 * Serves `desktop/`, `src/`, the playground preview bridge, the tracked fonts, and a built
 * `affine_desktop` wasm-bindgen package (`--pkg <dir>` with `affine_desktop.js`,
 * `affine_desktop_bg.wasm`, and the block search worker `search-worker.wasm`). Then, in
 * headless Chromium:
 *   1. The first load seeds the showcase workspace into IndexedDB.
 *   2. `Edgeless` and `New Page` create two documents. The page gets a new title and body.
 *   3. After `Page.reload`, the URL keeps the open document, IndexedDB holds the typed text,
 *      and the frame matches the frame before the reload, not the seeded first frame.
 *   4. The second workspace (`?workspace=ws-local-scratch`) keeps a new page the same way.
 *      Text typed right before a reload is in IndexedDB after it: the page flushes when it
 *      goes away, with no wait for the next timed save.
 *   5. A page without `indexedDB` starts the showcase in memory with zero errors.
 *   6. On an origin of its own, two tabs open the empty store at the same time. Without
 *      `navigator.locks`, a barrier holds each tab after it read the empty store until both
 *      did, so both seed the workspace. With `navigator.locks`, the second tab reads the
 *      store that the first tab seeded. In both cases a third tab that opens after them
 *      shows the sidebar (document, collection, and tag counts) and the page of one seed.
 *   7. With an HttpOnly cookie, direct public links render text and an image without using
 *      private storage or sending credentials. A private document returns an unavailable view.
 *   8. A click activates a sandboxed HTML preview. A wheel event over the preview
 *      reaches the canvas and returns pointer hits to it under the desktop CSP.
 *   9. Quick Search finds the paragraph of step 4 through the search worker and opens its
 *      page. No page before the first search requests a search file.
 *
 * Use `--cpu-rate` to slow the browser tab that creates and reloads the documents.
 *
 * Writes `first-load.png`, `before-reload.png`, `after-reload.png`,
 * `scratch-first-reload.png`, `scratch-second-reload.png`, `block-search.png`,
 * `block-search-open.png`, `no-indexeddb.png`,
 * `two-tabs-<locks|no-locks>-first.png`, and `two-tabs-<locks|no-locks>-third.png` to
 * `--out <dir>`.
 */

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  truncateSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { basename, extname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { inflateSync } from 'node:zlib';

import { publicImage, publicPages } from '../tests/desktop-public-fixture.mjs';
import {
  closeBrowserResources,
  connectBrowserTarget,
  createChromiumHarness,
  openPageTarget,
  SWIFTSHADER_OPTIONS,
} from './chromium-harness.mjs';
import { inspectV1 } from './yjs-v1-inspect.mjs';

const WEB_ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const REPO_ROOT = resolve(WEB_ROOT, '../../../..');
const PREVIEW_BRIDGE = join(
  REPO_ROOT,
  'blocksuite/crates/playground/web/preview-workers.js'
);
const FONTS_DIR = join(REPO_ROOT, 'packages/ui/tokens/fonts');
const WIDTH = 1280;
const HEIGHT = 800;
/** @type {Record<string, [number, number]>} */
const CLICKS = JSON.parse(`{
  "desktop.sidebar.new_page": [230, 64],
  "desktop.sidebar.new_doc_options": [230, 64],
  "desktop.sidebar.new_edgeless": [252, 130],
  "desktop.topbar.title": [345, 26]
}`);
const MAIN_WORKSPACE = 'ws-affine-desktop';
const SCRATCH_WORKSPACE = 'ws-local-scratch';
const DOC_PROPERTIES = 'db$docProperties';
const TITLE = 'Persisted Title';
const BODY = 'Body survives reload';
const SCRATCH_TITLE = 'Scratch Title';
const LAST_WORDS = 'typed right before reload';

const MIME_TYPES = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.wasm': 'application/wasm',
  '.ttf': 'font/ttf',
  '.zip': 'application/zip',
};

function parseArgs(argv) {
  const args = { pkg: '', out: '', cpuRate: 1, mode: 'parallel' };
  for (let i = 2; i < argv.length; i += 1) {
    if (argv[i] === '--pkg') args.pkg = resolve(argv[++i]);
    else if (argv[i] === '--out') args.out = resolve(argv[++i]);
    else if (argv[i] === '--cpu-rate') args.cpuRate = Number(argv[++i]);
    else if (argv[i] === '--serial') args.mode = 'serial';
    else if (argv[i] === '--shard=a') args.mode = 'a';
    else if (argv[i] === '--shard=b') args.mode = 'b';
    else throw new Error(`Unknown option ${argv[i]}`);
  }
  if (
    !args.pkg ||
    !args.out ||
    !Number.isFinite(args.cpuRate) ||
    args.cpuRate < 1
  ) {
    throw new Error(
      'Usage: verify-desktop-persistence.mjs --pkg <dir> --out <dir> [--cpu-rate <rate>] [--serial | --shard=a | --shard=b]'
    );
  }
  return args;
}

/** @param {string} pkgDir */
function loadStaticAssets(pkgDir) {
  const fonts = new Map(
    readdirSync(FONTS_DIR, { recursive: true })
      .map(String)
      .filter(rel => rel.endsWith('.ttf'))
      .map(rel => [basename(rel), readFileSync(join(FONTS_DIR, rel))])
  );
  const serifDir = join(
    REPO_ROOT,
    'packages/frontend/component/src/fonts/source-serif-4'
  );
  for (const name of readdirSync(serifDir).filter(name =>
    name.endsWith('.ttf')
  )) {
    fonts.set(name, readFileSync(join(serifDir, name)));
  }
  const pkg = new Map(
    readdirSync(pkgDir, { recursive: true, withFileTypes: true })
      .filter(entry => entry.isFile() || entry.isSymbolicLink())
      .map(entry => {
        const path = join(entry.parentPath, entry.name);
        return [
          path,
          {
            body: readFileSync(path),
            type: MIME_TYPES[extname(path)] ?? 'application/octet-stream',
          },
        ];
      })
  );
  return { fonts, pkg };
}

function staticFile(pkgDir, urlPath) {
  if (
    urlPath === '/desktop' ||
    urlPath === '/desktop/' ||
    /^\/workspace\/public-fixture\/(atlas|harbor)\/?$/.test(urlPath)
  )
    return join(WEB_ROOT, 'desktop/index.html');
  if (urlPath === '/preview-workers.js') return PREVIEW_BRIDGE;
  if (urlPath === '/assets/onboarding/onboarding.zip')
    return join(
      REPO_ROOT,
      'packages/frontend/templates/onboarding/onboarding.zip'
    );
  if (urlPath === '/desktop/search-worker.wasm')
    return join(pkgDir, 'search-worker.wasm');
  if (urlPath === '/workers/pdf-worker.wasm')
    return join(pkgDir, 'pdf-worker.wasm');
  if (
    [
      '/workers/pdf-worker.js',
      '/workers/preview-worker-core.js',
      '/wasm-scalar-rpc.js',
    ].includes(urlPath)
  ) {
    return join(WEB_ROOT, 'src', urlPath.slice(1));
  }
  for (const [prefix, dir] of [
    ['/desktop/', join(WEB_ROOT, 'desktop')],
    ['/src/', join(WEB_ROOT, 'src')],
    ['/pkg/', pkgDir],
  ]) {
    if (urlPath.startsWith(prefix)) {
      const file = resolve(dir, urlPath.slice(prefix.length));
      return file.startsWith(dir + '/') ? file : undefined;
    }
  }
  return;
}

const renderTime = {
  out: '',
  shard: '',
  shots: 0,
  shotMs: 0,
  decodes: 0,
  decodeMs: 0,
};

function paeth(left, up, upperLeft) {
  const pa = Math.abs(up - upperLeft);
  const pb = Math.abs(left - upperLeft);
  const pc = Math.abs(left + up - 2 * upperLeft);
  return pa <= pb && pa <= pc ? left : pb <= pc ? up : upperLeft;
}

const pngFilters = [
  () => 0,
  left => left,
  (_left, up) => up,
  (left, up) => (left + up) >> 1,
  paeth,
];

function decodePng(buf) {
  const start = performance.now();
  let offset = 8;
  let width = 0;
  let height = 0;
  let colorType = 0;
  const idat = [];
  while (offset < buf.length) {
    const len = buf.readUInt32BE(offset);
    const type = buf.subarray(offset + 4, offset + 8).toString('ascii');
    const data = buf.subarray(offset + 8, offset + 8 + len);
    offset += 12 + len;
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      colorType = data[9];
    } else if (type === 'IDAT') idat.push(data);
  }
  const bpp = colorType === 6 ? 4 : 3;
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * bpp;
  const rgb = new Uint8Array(width * height * 3);
  for (let y = 0, pixel = 0; y < height; y += 1) {
    const start = y * (stride + 1) + 1;
    const predict = pngFilters[raw[start - 1]];
    const prev = start - stride - 1;
    for (let i = 0; i < stride; i += bpp) {
      for (let channel = 0; channel < bpp; channel += 1) {
        const j = i + channel;
        const left = i >= bpp ? raw[start + j - bpp] : 0;
        const up = y ? raw[prev + j] : 0;
        const upperLeft = i >= bpp && y ? raw[prev + j - bpp] : 0;
        raw[start + j] += predict(left, up, upperLeft);
      }
      rgb[pixel++] = raw[start + i];
      rgb[pixel++] = raw[start + i + 1];
      rgb[pixel++] = raw[start + i + 2];
    }
  }
  renderTime.decodes += 1;
  renderTime.decodeMs += performance.now() - start;
  return { width, height, rgb };
}

/** Pixels of `img` inside the box where `test(r, g, b)` holds. */
function matching(img, [x0, y0, x1, y1], test) {
  const out = [];
  for (let y = y0; y < y1; y += 1) {
    for (let x = x0; x < x1; x += 1) {
      const i = (y * img.width + x) * 3;
      if (test(img.rgb[i], img.rgb[i + 1], img.rgb[i + 2])) out.push([x, y]);
    }
  }
  return out;
}

function bounds(points) {
  const xs = points.map(p => p[0]);
  const ys = points.map(p => p[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
}

/** Share of the pixels inside the box (the whole frame by default) that differ. */
function differentPixelRatio(
  a,
  b,
  [x0, y0, x1, y1] = [0, 0, a.width, a.height]
) {
  let diff = 0;
  for (let y = y0; y < y1; y += 1) {
    for (let x = x0; x < x1; x += 1) {
      const i = (y * a.width + x) * 3;
      if (
        Math.abs(a.rgb[i] - b.rgb[i]) +
          Math.abs(a.rgb[i + 1] - b.rgb[i + 1]) +
          Math.abs(a.rgb[i + 2] - b.rgb[i + 2]) >
        48
      )
        diff += 1;
    }
  }
  return diff / ((x1 - x0) * (y1 - y0));
}

/** The sidebar: document counts, favorites, folders, collections, and tags. */
const SIDEBAR = [0, 0, 258, HEIGHT];

const isDark = (r, g, b) => r < 110 && g < 110 && b < 110;

function hasDarkInk(img, threshold) {
  const { rgb } = img;
  const width = Math.min(WIDTH, img.width);
  const height = Math.min(HEIGHT, img.height);
  const stride = img.width * 3;
  let ink = 0;
  for (let y = 0; y < height; y += 1) {
    const row = y * stride;
    const end = row + width * 3;
    for (let i = row; i < end; i += 3) {
      if (isDark(rgb[i], rgb[i + 1], rgb[i + 2]) && ++ink > threshold) {
        return true;
      }
    }
  }
  return false;
}

async function connect(debugPort, target = null, errors = [], cspIssues = []) {
  target ??= await openPageTarget(debugPort);
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((ok, fail) => {
    ws.addEventListener('open', ok, { once: true });
    ws.addEventListener('error', fail, { once: true });
  });
  let nextId = 1;
  const pending = new Map();
  /** @type {(() => void) | null} */
  let onLoad = null;
  /** @type {Set<(msg: { method: string, params: any }) => void>} */
  const eventListeners = new Set();
  ws.addEventListener('message', ev => {
    const msg = JSON.parse(String(ev.data));
    if (msg.method) for (const listener of eventListeners) listener(msg);
    if (msg.method === 'Page.loadEventFired') {
      onLoad?.();
    } else if (msg.id && pending.has(msg.id)) {
      const { method, ok, fail } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) fail(new Error(`${method}: ${msg.error.message}`));
      else ok(msg.result);
    } else if (msg.method === 'Runtime.exceptionThrown') {
      errors.push(
        msg.params.exceptionDetails?.exception?.description ?? 'exception'
      );
    } else if (msg.method === 'Runtime.consoleAPICalled') {
      const text = msg.params.args.map(a => a.value ?? a.description).join(' ');
      if (msg.params.type === 'error') errors.push(text);
      else console.log(`[page console.${msg.params.type}] ${text}`);
    } else if (msg.method === 'Audits.issueAdded') {
      const details =
        msg.params.issue.details.contentSecurityPolicyIssueDetails;
      if (details) cspIssues.push(details);
    }
  });
  const send = (method, params = {}) =>
    new Promise((ok, fail) => {
      const id = nextId++;
      pending.set(id, { method, ok, fail });
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async expression => {
    const r = await send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.text);
    return r.result?.value;
  };
  const shot = async () => {
    const start = performance.now();
    const { data } = await send('Page.captureScreenshot', { format: 'png' });
    const png = Buffer.from(data, 'base64');
    renderTime.shots += 1;
    renderTime.shotMs += performance.now() - start;
    return png;
  };
  const click = async ([x, y]) => {
    await send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x,
      y,
      button: 'none',
    });
    for (const type of ['mousePressed', 'mouseReleased']) {
      await send('Input.dispatchMouseEvent', {
        type,
        x,
        y,
        button: 'left',
        buttons: type === 'mousePressed' ? 1 : 0,
        clickCount: 1,
      });
    }
  };
  const key = async (key, code, keyCode) => {
    for (const type of ['rawKeyDown', 'keyUp']) {
      await send('Input.dispatchKeyEvent', {
        type,
        key,
        code,
        windowsVirtualKeyCode: keyCode,
        nativeVirtualKeyCode: keyCode,
      });
    }
  };
  await send('Page.enable');
  await send('Runtime.enable');
  await send('Audits.enable');
  await send('Emulation.setDeviceMetricsOverride', {
    width: WIDTH,
    height: HEIGHT,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await send('Emulation.setFocusEmulationEnabled', { enabled: true });
  /** Navigates with `method` and waits for the load event of the new page. */
  const load = async (method, params = {}) => {
    const loaded = new Promise(ok => {
      onLoad = ok;
    });
    await send(method, params);
    await loaded;
  };
  /** Calls `listener` with each CDP event until the returned function is called. */
  const onEvent = listener => {
    eventListeners.add(listener);
    return () => eventListeners.delete(listener);
  };
  return {
    target,
    ws,
    send,
    load,
    onEvent,
    evaluate,
    shot,
    click,
    key,
    errors,
    cspIssues,
  };
}

const sleep = ms => new Promise(r => setTimeout(r, ms));

/** Reports whether the boot overlay is still in the DOM; throws on boot error. */
async function bootOverlayPending(page) {
  const state = await page.evaluate(
    "(() => { const el = document.getElementById('boot'); return el ? (el.dataset?.state || 'loading') : null; })()"
  );
  if (state === 'error' || state === 'fatal') {
    const msg = await page.evaluate(
      "document.getElementById('boot-message')?.textContent ?? ''"
    );
    throw new Error(`Boot overlay failed (${state}): ${msg}`);
  }
  return state !== null;
}

/** Waits until the sidebar and the page show ink in two equal frames in a row. */
async function settledFrame(page) {
  let last = null;
  for (let i = 0; i <= 120; i += 1) {
    if (i > 0) await sleep(500);
    if (await bootOverlayPending(page)) {
      last = null;
      continue;
    }
    const png = await page.shot();
    const img = decodePng(png);
    if (
      last &&
      hasDarkInk(img, 500) &&
      differentPixelRatio(last.img, img) < 0.001
    ) {
      return { png, img };
    }
    last = { png, img };
  }
  const path = join(
    renderTime.out,
    `desktop-unstable-frame-${renderTime.shard}.png`
  );
  writeFileSync(path, last ? last.png : await page.shot());
  throw new Error(
    `The desktop did not render a stable frame (last frame in ${path}). Errors: ${page.errors.join('; ')}`
  );
}

/** End of the first line of large dark text right of the sidebar: the page title. */
function titleEnd(img, sidebarRight) {
  let band = null;
  for (let y = 100; y < 400 && !band; y += 1) {
    const row = matching(
      img,
      [sidebarRight + 40, y, WIDTH - 40, y + 1],
      isDark
    );
    if (row.length > 20) band = y;
  }
  assert.ok(band !== null, 'the page shows a title');
  const ink = matching(
    img,
    [sidebarRight + 40, band, WIDTH - 40, band + 28],
    isDark
  );
  const [, y0, x1, y1] = bounds(ink);
  return [x1 - 2, (y0 + y1) >> 1];
}

/** Waits for an observable browser state. */
async function waitFor(description, read) {
  const deadline = performance.now() + 15000;
  do {
    const result = await read();
    if (result) return result;
    await sleep(50);
  } while (performance.now() < deadline);
  throw new Error(`Timed out waiting for ${description}`);
}

/** Reads snapshots and updates together in one read-only transaction. */
async function readStore(
  page,
  workspaceId,
  docId,
  dbName = 'local:workspace:' + workspaceId
) {
  const rows = await readStoreRows(page, dbName, docId);
  return docId === undefined
    ? rows
    : inspectV1(rows.map(row => Uint8Array.from(row)));
}

/** Read the stored frames or document IDs without decoding their contents. */
function readStoreRows(page, dbName, docId) {
  return page.evaluate(`(async () => {
    const read = req => new Promise((ok, fail) => {
      req.onsuccess = () => ok(req.result);
      req.onerror = () => fail(req.error);
    });
    const open = indexedDB.open(${JSON.stringify(dbName)});
    open.onupgradeneeded = () => open.transaction.abort();
    const db = await read(open);
    try {
      const tx = db.transaction(['snapshots', 'updates'], 'readonly');
      const id = ${JSON.stringify(docId ?? null)};
      const snapshots = tx.objectStore('snapshots');
      const updates = tx.objectStore('updates');
      return await Promise.all(id === null
        ? [read(snapshots.getAllKeys()), read(updates.getAllKeys())]
        : [read(snapshots.get(id)), read(updates.index('docId').getAll(id))])
        .then(([snapshot, pending]) => id === null
          ? [...new Set([...snapshot, ...pending.map(key => key[0])])]
          : [snapshot, ...pending].filter(row => row?.bin?.byteLength)
              .map(row => Array.from(new Uint8Array(row.bin))));
    } finally {
      db.close();
    }
  })()`);
}

async function routeDoc(page, workspaceId, previous) {
  return waitFor('the new document route', async () => {
    const query = new URLSearchParams(await page.evaluate('location.search'));
    const id = query.get('doc');
    return query.get('workspace') === workspaceId && id && id !== previous
      ? id
      : null;
  });
}

async function documentText(page, workspaceId, docId, dbName) {
  const doc = await readStore(page, workspaceId, docId, dbName);
  const blocks = [...doc.map('blocks').values()].filter(
    block => block instanceof Map
  );
  return {
    title: blocks
      .find(block => block.get('sys:flavour') === 'affine:page')
      ?.get('prop:title'),
    paragraphs: blocks
      .filter(block => block.get('sys:flavour') === 'affine:paragraph')
      .map(block => block.get('prop:text'))
      .filter(text => text !== ''),
  };
}

const IME_STATE = `(() => {
  const input = document.activeElement;
  return input instanceof HTMLTextAreaElement
    ? { value: input.value, start: input.selectionStart, end: input.selectionEnd }
    : null;
})()`;

function hasTitleBorder(img) {
  const [x, y] = CLICKS['desktop.topbar.title'];
  const accent = (r, g, b) => b > 185 && g - r > 30 && b - g > 20;
  for (let row = y - 16; row <= y + 16; row++) {
    if (matching(img, [x, row, x + 150, row + 1], accent).length > 100)
      return true;
  }
  return false;
}

async function renamePage(page, title) {
  const initial = await page.evaluate(IME_STATE);
  await page.click(CLICKS['desktop.topbar.title']);
  await waitFor('the focused topbar title', async () => {
    if (!hasTitleBorder(decodePng(await page.shot()))) return false;
    const input = await page.evaluate(IME_STATE);
    // The newly created page has an empty title. The mirror must show that field.
    return input?.value === '' && input.start === 0 && input.end === 0;
  });
  assert.notEqual(
    initial?.value,
    title,
    'the textarea does not already hold the target title'
  );
  await page.send('Input.insertText', { text: title });
  await waitFor(
    'the typed topbar title',
    async () => (await page.evaluate(IME_STATE))?.value === title
  );
  await page.key('Enter', 'Enter', 13);
  await waitFor(
    'the closed topbar title input',
    async () => !hasTitleBorder(decodePng(await page.shot()))
  );
}

async function createPage(page, workspaceId, title, body) {
  const previous = new URLSearchParams(
    await page.evaluate('location.search')
  ).get('doc');
  await page.click(CLICKS['desktop.sidebar.new_page']);
  const docId = await routeDoc(page, workspaceId, previous);
  await settledFrame(page);
  await renamePage(page, title);
  const frame = await settledFrame(page);
  await page.click(titleEnd(frame.img, SIDEBAR[2]));
  await waitFor(
    'the editor title input',
    async () => (await page.evaluate(IME_STATE))?.value === title
  );
  await page.key('End', 'End', 35);
  await page.key('Enter', 'Enter', 13);
  await waitFor(
    'the empty paragraph input',
    async () => (await page.evaluate(IME_STATE))?.value === ''
  );
  await page.send('Input.insertText', { text: body });
  // A reload right after this call must not unload the page before the editor has the text.
  await waitFor(
    'the typed paragraph',
    async () => (await page.evaluate(IME_STATE))?.value === body
  );
  return docId;
}

/** Wait for Chromium to commit a frame before the next input. */
function commitFrame(page) {
  return page.evaluate(
    'new Promise(ok => requestAnimationFrame(() => requestAnimationFrame(ok)))'
  );
}

/** @param {Awaited<ReturnType<typeof connect>>} page */
async function checkHtmlPreviewWheel(page) {
  const x = 920;
  const y = 440;
  await page.evaluate(`(() => {
    const canvas = document.querySelector('canvas');
    const state = window.previewWheelTest = { loaded: false, wheels: [], violations: [] };
    document.addEventListener('securitypolicyviolation', event => {
      state.violations.push(event.violatedDirective);
    });
    canvas.addEventListener('wheel', event => {
      state.wheels.push({
        deltaY: event.deltaY, x: event.clientX, y: event.clientY,
        isTrusted: event.isTrusted,
      });
    });
    window.__playgroundPreview.mountHtmlEmbed(
      'wheel-test', '<!doctype html><p>Static HTML preview</p>',
      { x: ${x - 100}, y: ${y - 60}, w: 200, h: 120 }
    );
    document.querySelector('#embed-layer iframe').addEventListener('load', () => {
      state.loaded = true;
    }, { once: true });
  })()`);
  await waitFor('the HTML preview to load', () =>
    page.evaluate('window.previewWheelTest.loaded')
  );
  // Wait for Chromium's compositor to commit the newly mounted embed and
  // updated `pointer-events` / focus state before dispatching CDP wheel input.
  await commitFrame(page);
  const hit = `document.elementFromPoint(${x}, ${y})`;
  const iframe = "document.querySelector('#embed-layer iframe')";
  assert.equal(await page.evaluate(`${hit}?.tagName`), 'CANVAS');
  await page.click([x, y]);
  assert.equal(await page.evaluate(`${iframe}?.style.pointerEvents`), 'auto');
  assert.equal(await page.evaluate(`${hit} === ${iframe}`), true);
  await commitFrame(page);
  await page.click([x, y]);
  await waitFor('the HTML preview iframe to focus', () =>
    page.evaluate(`document.activeElement === ${iframe}`)
  );
  await commitFrame(page);

  await page.send('Input.dispatchMouseEvent', {
    type: 'mouseWheel',
    x,
    y,
    deltaX: 0,
    deltaY: 90,
  });
  let wheels;
  try {
    wheels = await waitFor('the wheel event on the canvas', async () => {
      assert.deepEqual(page.cspIssues, [], 'Chromium reports no CSP issues');
      const state = await page.evaluate('window.previewWheelTest');
      assert.deepEqual(state.violations, [], 'the page has no CSP violations');
      return state.wheels.length && state.wheels;
    });
  } catch (error) {
    return failWithWheelDiagnostics(page, error, { x, y, iframe, hit });
  }
  assert.deepEqual(wheels, [{ deltaY: 90, x, y, isTrusted: false }]);
  assert.equal(await page.evaluate(`${iframe}?.style.pointerEvents`), 'none');
  assert.equal(await page.evaluate(`${hit}?.tagName`), 'CANVAS');
  console.log(
    'HTML preview wheel passed: +90 reached the canvas, pointer hits returned to it, and Chromium reported zero CSP violations'
  );
}

/** Save Chromium compositor frames with their original capture times. */
async function recordExternalDrop(page, dir) {
  if (!dir) return async () => {};
  mkdirSync(dir, { recursive: true });
  const frames = [];
  const receive = event => {
    const message = JSON.parse(event.data);
    if (message.method !== 'Page.screencastFrame') return;
    const { data, metadata, sessionId } = message.params;
    void page.send('Page.screencastFrameAck', { sessionId });
    frames.push({ time: metadata.timestamp, data });
  };
  page.ws.addEventListener('message', receive);
  await page.send('Page.startScreencast', { format: 'jpeg', quality: 90 });
  return async () => {
    await page.send('Page.stopScreencast');
    page.ws.removeEventListener('message', receive);
    const files = frames.flatMap(({ time, data }, index) => {
      const name = `frame-${index}.jpg`;
      writeFileSync(join(dir, name), Buffer.from(data, 'base64'));
      const next = frames[index + 1]?.time;
      return next > time
        ? [`file ${name}`, `duration ${next - time}`]
        : [`file ${name}`];
    });
    writeFileSync(join(dir, 'frames.txt'), files.join('\n') + '\n');
  };
}

/**
 * Send Chromium drag data through the native input pipeline. Chromium exposes
 * local files to the page only when the drag ends in a drop.
 * @param {Awaited<ReturnType<typeof connect>>} page
 * @param {string} url
 * @param {(name: string, png: Buffer) => void} save
 */
async function checkExternalDrop(page, url, save, workTmp) {
  const fixtures = mkdtempSync(join(workTmp, 'affine-drop-'));
  let stopRecording;
  const transfer = (files, uri = '') => ({
    items: uri ? [{ mimeType: 'text/uri-list', data: uri }] : [],
    files,
    dragOperationsMask: 1,
  });
  const input = (type, data, x = 1080, y = 385) =>
    page.send('Input.dispatchDragEvent', { type, x, y, data });
  const shield = () =>
    page.evaluate("!!document.querySelector('[data-external-drag-shield]')");
  try {
    await page.load('Page.navigate', { url });
    await settledFrame(page);
    await page.evaluate(`(() => {
      const key = 'affine.desktop.workspaceRegistry';
      const list = JSON.parse(localStorage.getItem(key) || '[]');
      if (!list.some(entry => entry && entry.id === ${JSON.stringify(SCRATCH_WORKSPACE)})) {
        list.push({ id: ${JSON.stringify(SCRATCH_WORKSPACE)}, name: 'Local Research Vault', cloud: false });
        localStorage.setItem(key, JSON.stringify(list));
      }
    })()`);
    await page.load('Page.navigate', {
      url: `${url}&workspace=${SCRATCH_WORKSPACE}`,
    });
    await settledFrame(page);
    const query = new URLSearchParams(await page.evaluate('location.search'));
    if (query.get('workspace') !== SCRATCH_WORKSPACE || !query.get('doc')) {
      await page.click(CLICKS['desktop.sidebar.new_page']);
    }
    const id = await routeDoc(page, SCRATCH_WORKSPACE);
    const route = new URL(url);
    route.search = new URLSearchParams({
      workspace: SCRATCH_WORKSPACE,
      doc: id,
      mode: 'edgeless',
      split: '1',
      theme: 'light',
    }).toString();
    await page.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await page.load('Page.navigate', { url: String(route) });
    const light = await settledFrame(page);
    save('external-drop-light-before.png', light.png);

    const entries = [
      ['Blue.png', readFileSync(join(REPO_ROOT, 'tests/fixtures/blue.png'))],
      [
        'Sample.pdf',
        readFileSync(
          join(REPO_ROOT, 'packages/common/native/fixtures/sample.pdf')
        ),
      ],
      ['Notes.txt', Buffer.from('A desktop file drop.')],
    ];
    const filePaths = entries.map(([name, bytes]) => {
      const path = join(fixtures, name);
      writeFileSync(path, bytes);
      return path;
    });
    const expected = entries.map(
      ([, bytes]) =>
        createHash('sha256').update(bytes).digest('base64url') + '='
    );
    const blocks = async () =>
      [
        ...(await readStore(page, SCRATCH_WORKSPACE, id))
          .map('blocks')
          .values(),
      ].filter(block => block instanceof Map);
    const media = async () =>
      (await blocks()).filter(block =>
        expected.includes(block.get('prop:sourceId'))
      );
    const blobData = () =>
      page.evaluate(`(async () => {
        const read = req => new Promise((ok, fail) => {
          req.onsuccess = () => ok(req.result);
          req.onerror = () => fail(req.error);
        });
        const db = await read(indexedDB.open('local:workspace:${SCRATCH_WORKSPACE}'));
        try {
          const store = db.transaction('blobData').objectStore('blobData');
          const keys = ${JSON.stringify(expected)};
          const rows = await Promise.all(keys.map(key => read(store.get(key))));
          return rows.map(row => row ? Array.from(new Uint8Array(row.data)) : null);
        } finally {
          db.close();
        }
      })()`);

    await page.evaluate(`window.__playgroundPreview.mountHtmlEmbed(
      'drop-test', '<!doctype html><title>Static HTML preview</title>',
      { x: 780, y: 230, w: 370, h: 130 }
    )`);
    const frame = "document.querySelector('#embed-layer iframe')";
    await page.click([810, 270]);
    assert.equal(await page.evaluate(`${frame}?.style.pointerEvents`), 'auto');
    const files = transfer(filePaths);
    stopRecording = await recordExternalDrop(
      page,
      process.env.AFFINE_EXTERNAL_DROP_FRAMES
    );
    await input('dragEnter', files, 960, 385);
    await waitFor('the drag shield', shield);
    assert.equal(await page.evaluate(`${frame}?.style.pointerEvents`), 'none');
    await commitFrame(page);
    await input('dragOver', files, 1080, 270);
    await commitFrame(page);
    save('external-drop-light-page-hover.png', await page.shot());
    await page.key('Escape', 'Escape', 27);
    assert.equal(await shield(), false);
    assert.equal(await page.evaluate(`${frame}?.style.pointerEvents`), 'auto');
    await input('dragOver', files);
    assert.equal(await shield(), false);
    await input('drop', files);
    assert.deepEqual(await media(), []);
    // Chromium can suppress drop when the target declines the drag. Reload
    // to end that CDP gesture and check the document before a new drag.
    await page.load('Page.reload');
    await settledFrame(page);
    assert.deepEqual(await media(), []);

    await input('dragEnter', files, 960, 385);
    await waitFor('the drag shield after re-entry', shield);
    await commitFrame(page);
    await input('dragOver', files);
    await input('drop', files);
    assert.equal(await shield(), false);
    await waitFor(
      'the three dropped files',
      async () => (await media()).length === 3
    );
    assert.deepEqual(
      (await media()).map(block => [
        block.get('sys:flavour'),
        block.get('prop:sourceId'),
      ]),
      [
        ['affine:image', expected[0]],
        ['affine:attachment', expected[1]],
        ['affine:attachment', expected[2]],
      ]
    );
    save('external-drop-light-after.png', (await settledFrame(page)).png);
    await stopRecording();
    stopRecording = undefined;
    await page.load('Page.reload');
    await settledFrame(page);
    assert.deepEqual(
      (await media()).map(block => block.get('prop:sourceId')),
      expected
    );
    assert.deepEqual(
      await blobData(),
      entries.map(([, bytes]) => [...bytes])
    );

    const upper = join(fixtures, 'too-large.pdf');
    const empty = join(fixtures, 'empty.txt');
    writeFileSync(upper, '');
    truncateSync(upper, 64 * 1024 * 1024 + 1);
    writeFileSync(empty, '');
    const link = 'https://example.com/drop';
    for (const data of [
      transfer([], link),
      transfer(
        [upper, empty, filePaths[2]],
        'file:///tmp/notes\r\nhttps://example.com/mixed'
      ),
    ]) {
      await input('dragEnter', data);
      await input('dragOver', data);
      await input('drop', data);
      assert.equal(await shield(), false);
    }
    await waitFor('the URL and mixed drop', async () => {
      const urls = new Set(
        (await blocks()).map(block => block.get('prop:url'))
      );
      return urls.has(link) && urls.has('https://example.com/mixed');
    });
    const afterMixed = await blocks();
    assert.equal(
      afterMixed.filter(block => block.get('prop:url') === link).length,
      1
    );
    assert.equal(
      afterMixed.filter(
        block => block.get('prop:url') === 'https://example.com/mixed'
      ).length,
      1
    );
    assert.equal(
      afterMixed.filter(block => block.get('prop:sourceId') === expected[2])
        .length,
      2
    );
    assert.ok(
      afterMixed.every(
        block =>
          !['too-large.pdf', 'empty.txt'].includes(block.get('prop:name'))
      )
    );
    assert.deepEqual(page.cspIssues, []);

    route.searchParams.set('theme', 'dark');
    await page.load('Page.navigate', { url: String(route) });
    await settledFrame(page);
    // Move the note down to leave an open area on the canvas above it.
    await page.send('Input.dispatchMouseEvent', {
      type: 'mouseWheel',
      x: 275,
      y: 180,
      deltaX: 0,
      deltaY: -330,
    });
    const darkBefore = await settledFrame(page);
    save('external-drop-dark-before.png', darkBefore.png);
    const image = transfer([filePaths[0]]);
    const hasCanvasImage = async () =>
      (await blocks()).some(block => {
        if (block.get('prop:sourceId') !== expected[0]) return false;
        const frame = block.get('prop:xywh');
        if (typeof frame !== 'string') return false;
        const [, , width, height] = JSON.parse(frame);
        return width >= 12 && height === 12;
      });
    assert.equal(await hasCanvasImage(), false);
    await input('dragEnter', image, 390, 150);
    await commitFrame(page);
    await input('dragOver', image, 390, 150);
    await commitFrame(page);
    save('external-drop-dark-edgeless-hover.png', await page.shot());
    await input('drop', image, 390, 150);
    await waitFor('the Edgeless image on the canvas', hasCanvasImage);
    const darkAfter = await settledFrame(page);
    assert.ok(
      differentPixelRatio(darkBefore.img, darkAfter.img, [390, 150, 450, 180]) >
        0,
      'the dropped image is visible at the canvas drop point'
    );
    save('external-drop-dark-after.png', darkAfter.png);
    assert.equal(await shield(), false);
    console.log(
      'External drop passed: inactive Page pane, Edgeless canvas, cold reload, URLs, limits, and cancel'
    );
  } finally {
    try {
      await stopRecording?.();
    } finally {
      rmSync(fixtures, { force: true, recursive: true });
    }
  }
}

/**
 * @param {Pick<Awaited<ReturnType<typeof connect>>, 'ws' | 'send' | 'evaluate'>} page
 * @param {unknown} error
 * @param {{x: number, y: number, iframe: string, hit: string}} target
 */
export async function failWithWheelDiagnostics(
  page,
  error,
  { x, y, iframe, hit }
) {
  if (page.ws.readyState !== WebSocket.OPEN) throw error;
  const listeners = new AbortController();
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let timer;
  let message;
  try {
    const interrupted = new Promise((_, reject) => {
      const onDisconnect = () => reject(error);
      const options = { once: true, signal: listeners.signal };
      page.ws.addEventListener('close', onDisconnect, options);
      page.ws.addEventListener('error', onDisconnect, options);
      timer = setTimeout(() => reject(error), 1_000);
    });
    // Promise.all observes both CDP requests even after the race ends.
    const [version, snapshot] = await Promise.race([
      Promise.all([
        page.send('Browser.getVersion'),
        page.evaluate(`(() => {
          const describe = element => element && {
            tagName: element.tagName,
            id: element.id,
            className: element.getAttribute('class') ?? '',
          };
          const frame = ${iframe};
          const state = window.previewWheelTest;
          return {
            activeElement: describe(document.activeElement),
            iframe: frame && {
              bounds: frame.getBoundingClientRect().toJSON(),
              pointerEvents: frame.style.pointerEvents,
              sandbox: frame.getAttribute('sandbox'),
            },
            hitElement: describe(${hit}),
            wheelCount: state?.wheels.length ?? null,
            lastWheel: state?.wheels.at(-1) ?? null,
          };
        })()`),
      ]),
      interrupted,
    ]);
    const diagnostics = { product: version.product, x, y, ...snapshot };
    message = `${String(error)}\nHTML preview wheel diagnostics\n${JSON.stringify(diagnostics)}`;
  } catch {
    throw error;
  } finally {
    clearTimeout(timer);
    listeners.abort();
  }
  throw new Error(message, { cause: error });
}

async function waitForCleanup(tasks, message) {
  const results = await Promise.allSettled(tasks);
  const failures = results.filter(result => result.status === 'rejected');
  if (failures.length) {
    throw new AggregateError(
      failures.map(result => result.reason),
      message
    );
  }
}

async function listen(server, signal, release) {
  signal.throwIfAborted();
  let closing;
  const close = () => {
    closing ??= new Promise((ok, fail) => {
      release();
      server.close(error => {
        if (error) fail(error);
        else ok();
      });
      server.closeAllConnections();
    });
    return closing;
  };
  signal.addEventListener('abort', () => void close().catch(console.error), {
    once: true,
  });
  await new Promise((ok, fail) => {
    server.once('error', fail);
    server.listen(0, '127.0.0.1', ok);
  });
  const { port } = /** @type {import('node:net').AddressInfo} */ (
    server.address()
  );
  return {
    origin: `http://127.0.0.1:${port}`,
    close,
  };
}

async function closePage(browser, { target, ws }) {
  try {
    const result = await browser.send('Target.closeTarget', {
      targetId: target.id,
    });
    assert.equal(result.success, true, 'Chromium closed the page target');
  } finally {
    ws.close();
  }
}

async function withPage(debugPort, browser, run) {
  const page = await connect(debugPort);
  try {
    return await run(page);
  } finally {
    await closePage(browser, page);
  }
}

async function runShard(args, assets, shard) {
  Object.assign(renderTime, {
    out: args.out,
    shard,
    shots: 0,
    shotMs: 0,
    decodes: 0,
    decodeMs: 0,
  });
  requested.clear();
  const save = (name, png) => writeFileSync(join(args.out, name), png);
  const timings = [];
  async function measure(name, run) {
    const start = performance.now();
    try {
      return await run();
    } finally {
      timings.push(`${name} ${Math.round(performance.now() - start)} ms`);
    }
  }

  const publicFixture = publicDocumentFixture();
  const cloudFixture = desktopCloudFixture();
  const serve = serveDesktop(args.pkg, assets);
  const server = createServer((req, res) => {
    if (!publicFixture.handle(req, res) && !cloudFixture.handle(req, res)) {
      serve(req, res);
    }
  });
  const stop = new AbortController();
  const onSignal = () => stop.abort();
  const harness = createChromiumHarness({
    tmpPrefix: 'affine-desktop-persist-',
  });
  process.prependListener('SIGINT', onSignal);
  process.prependListener('SIGTERM', onSignal);
  let browser;
  let connection;
  try {
    connection = await listen(server, stop.signal, () =>
      cloudFixture.releaseCatalog()
    );
    const url = `${connection.origin}/desktop?theme=light`;
    const debugPort = await measure('launch Chromium', () =>
      harness.launchChromium(SWIFTSHADER_OPTIONS)
    );
    browser = await connectBrowserTarget(debugPort);

    if (shard === 'a') {
      const { initialRoot, scratchId } = await withPage(
        debugPort,
        browser,
        async page => {
          if (args.cpuRate !== 1) {
            await page.send('Emulation.setCPUThrottlingRate', {
              rate: args.cpuRate,
            });
          }
          const result = await measure('persistence', () =>
            checkPersistence(page, url, save)
          );
          await measure('HTML preview wheel', () =>
            checkHtmlPreviewWheel(page)
          );
          assert.deepEqual(page.errors, []);
          return result;
        }
      );
      await withPage(debugPort, browser, page =>
        measure('no IndexedDB', async () => {
          await page.send('Page.addScriptToEvaluateOnNewDocument', {
            source:
              "Object.defineProperty(window, 'indexedDB', { value: undefined });",
          });
          await page.load('Page.navigate', { url });
          const memory = await settledFrame(page);
          save('no-indexeddb.png', memory.png);
          assert.deepEqual(page.errors, []);
        })
      );
      // Run `cloud` before `cloud restore`: `cloud` starts with `offline: true`,
      // and `cloud restore` resets the fixture state at entry.
      await withPage(debugPort, browser, page =>
        measure('cloud', () => checkDesktopCloud(page, url, cloudFixture))
      );
      await withPage(debugPort, browser, async page => {
        if (args.cpuRate !== 1) {
          await page.send('Emulation.setCPUThrottlingRate', {
            rate: args.cpuRate,
          });
        }
        await measure('block search', () =>
          checkBlockSearch(page, url, scratchId, save)
        );
      });
      await withPage(debugPort, browser, page =>
        measure('cloud restore', () =>
          checkDesktopCloudRestore(page, url, cloudFixture, initialRoot, save)
        )
      );
    } else {
      await withPage(debugPort, browser, page =>
        measure('public reader', () =>
          checkPublicReader(page, url, publicFixture, save)
        )
      );
      await measure('public back', () =>
        checkPublicBack(debugPort, browser, url, publicFixture, save)
      );
      await withPage(debugPort, browser, page =>
        measure('public reconnect', () =>
          checkPublicReconnect(page, url, publicFixture, save)
        )
      );
      for (const locks of [false, true]) {
        await measure(`two first opens (${locks ? 'locks' : 'no locks'})`, () =>
          checkTwoFirstOpens(
            debugPort,
            browser,
            args.pkg,
            assets,
            stop.signal,
            locks,
            save
          )
        );
      }
      await withPage(debugPort, browser, async page => {
        if (args.cpuRate !== 1) {
          await page.send('Emulation.setCPUThrottlingRate', {
            rate: args.cpuRate,
          });
        }
        await measure('external drop', () =>
          checkExternalDrop(page, url, save, harness.workTmp)
        );
        assert.deepEqual(page.errors, []);
      });
      assert.deepEqual(
        searchFiles(),
        [],
        'no page requested a search file before a search'
      );
    }
  } finally {
    try {
      await measure('close Chromium and HTTP server', () =>
        waitForCleanup(
          [connection?.close(), closeBrowserResources(harness, browser)],
          'Shard cleanup failed'
        )
      );
    } finally {
      process.off('SIGINT', onSignal);
      process.off('SIGTERM', onSignal);
      console.log(`Shard ${shard} stage durations: ${timings.join(', ')}`);
      console.log(
        `Shard ${shard} frame costs within stages: ${renderTime.shots} captures in ${Math.round(renderTime.shotMs)} ms, ` +
          `${renderTime.decodes} decodes in ${Math.round(renderTime.decodeMs)} ms`
      );
    }
  }
}

async function runParallel(args) {
  const children = [];
  let interrupted;
  const stopChildren = () => {
    for (const child of children) {
      if (
        child.pid !== undefined &&
        child.pid > 0 &&
        child.exitCode === null &&
        child.signalCode === null &&
        !child.killed
      ) {
        child.kill('SIGTERM');
      }
    }
  };
  const onSignal = signal => {
    interrupted ??= signal;
    stopChildren();
  };
  process.on('SIGINT', onSignal);
  process.on('SIGTERM', onSignal);
  try {
    const results = await Promise.allSettled(
      ['a', 'b'].map(shard => {
        const child = spawn(
          process.execPath,
          [
            fileURLToPath(import.meta.url),
            '--pkg',
            args.pkg,
            '--out',
            args.out,
            '--cpu-rate',
            String(args.cpuRate),
            `--shard=${shard}`,
          ],
          { stdio: ['ignore', 'pipe', 'pipe'] }
        );
        children.push(child);
        for (const [stream, log] of [
          [child.stdout, console.log],
          [child.stderr, console.error],
        ]) {
          createInterface({ input: stream }).on('line', line =>
            log(`[shard-${shard}] ${line}`)
          );
        }
        return new Promise((ok, fail) => {
          let failure;
          child.on('error', error => {
            failure ??= error;
            stopChildren();
          });
          child.once('exit', (code, signal) => {
            if (code !== 0) {
              failure ??= new Error(
                `Shard ${shard} exited with ${signal ?? code}`
              );
              stopChildren();
            }
          });
          child.once('close', () => {
            if (failure) fail(failure);
            else ok();
          });
        });
      })
    );
    if (interrupted) throw new Error(`Stopped by ${interrupted}`);
    const failures = results.filter(result => result.status === 'rejected');
    if (failures.length) {
      throw new AggregateError(
        failures.map(result => result.reason),
        'Desktop persistence failed'
      );
    }
  } finally {
    process.off('SIGINT', onSignal);
    process.off('SIGTERM', onSignal);
  }
}

async function main() {
  const args = parseArgs(process.argv);
  assert.ok(
    existsSync(join(args.pkg, 'affine_desktop.js')) ||
      existsSync(join(args.pkg, 'affine_desktop_webgl.js')),
    'the package has affine_desktop.js or affine_desktop_webgl.js'
  );
  mkdirSync(args.out, { recursive: true });
  if (args.mode === 'parallel') {
    await runParallel(args);
  } else {
    const assets = loadStaticAssets(args.pkg);
    const shards = args.mode === 'serial' ? ['a', 'b'] : [args.mode];
    for (const shard of shards) await runShard(args, assets, shard);
  }
  if (args.mode === 'parallel' || args.mode === 'serial') {
    console.log(
      'Web Desktop persistence passed: reload kept the created documents, and two first opens show the content of one seed'
    );
  }
}

/** The server probes that the shell sends beside the account requests, in any order. */
const CLOUD_PROBES = new Set(['serverConfig']);
const SIGNED_IN = /(?:^|; )affine_session=desktop(?:;|$)/;

/**
 * The answer of the cloud fixture to one operation: the HTTP status and the JSON body.
 * An operation that the fixture does not know gets HTTP 400.
 *
 * @param {{ offline: boolean, expired: boolean, workspaces: string[], account: object }} state
 * @param {string} operation
 * @param {{ cookie?: string, origin: string }} request
 */
export function cloudFixtureAnswer(state, operation, { cookie, origin }) {
  if (state.offline) {
    return { status: 503, body: { name: 'SERVICE_UNAVAILABLE' } };
  }
  if (state.expired) {
    return { status: 401, body: { name: 'AUTHENTICATION_REQUIRED' } };
  }
  switch (operation) {
    case 'session':
      // As the server does, a request without the session cookie names no user.
      return {
        status: 200,
        body: { user: SIGNED_IN.test(cookie ?? '') ? state.account : null },
      };
    case 'accountProfile':
      return { status: 200, body: { data: { currentUser: state.account } } };
    case 'listWorkspaces':
      return {
        status: 200,
        body: {
          data: {
            workspaces: state.workspaces.map(id => ({
              id,
              role: 'Owner',
              permissions: { Workspace_CreateDoc: true },
            })),
          },
        },
      };
    case 'listNotifications':
      return {
        status: 200,
        body: {
          data: {
            currentUser: {
              notifications: {
                edges: [],
                pageInfo: {
                  startCursor: null,
                  endCursor: null,
                  hasNextPage: false,
                },
                totalCount: 0,
              },
            },
          },
        },
      };
    case 'serverConfig':
      // No `OAuth` feature, so the probe sends no `oauthProviders` query after it.
      return {
        status: 200,
        body: {
          data: {
            serverConfig: {
              version: '0.27.5',
              baseUrl: origin,
              name: 'Mock AFFiNE',
              features: [],
              type: 'Affine',
              initialized: true,
              credentialsRequirement: {
                password: { minLength: 8, maxLength: 32 },
              },
            },
          },
        },
      };
    default:
      return { status: 400, body: {} };
  }
}

/**
 * Checks the cloud requests of one step. The requests of `ordered` come in this order, each
 * request of `after` comes after them in any order, and `extra` names the other operations
 * that the step can send. Each server probe (`CLOUD_PROBES`) can come at any place. With
 * `exact`, `ordered` and `after` each occur once and no other account request occurs.
 * Every request has the HTTP status `status`. A server probe, and with `credentials` every
 * request, sends the session cookie, and each GraphQL request among them the CSRF token.
 *
 * @param {Array<{ operation: string, status: number, cookie?: string, csrf?: string }>} requests
 * @param {{ ordered: string[], after?: string[], extra?: string[], status: number, exact?: boolean, credentials?: boolean }} expected
 */
export function assertCloudRequests(
  requests,
  {
    ordered,
    after = [],
    extra = [],
    status,
    exact = false,
    credentials = false,
  }
) {
  const trace = requests.map(r => `${r.operation} ${r.status}`).join(', ');
  const allowed = new Set([...ordered, ...after, ...extra]);
  const account = requests
    .filter(r => !CLOUD_PROBES.has(r.operation))
    .map(r => r.operation);
  for (const operation of account) {
    assert.ok(
      allowed.has(operation),
      `unknown cloud request ${operation}: ${trace}`
    );
  }
  if (exact) {
    assert.deepEqual(account.slice(0, ordered.length), ordered, trace);
    assert.deepEqual(
      account.slice(ordered.length).sort(),
      [...after].sort(),
      trace
    );
  }
  const at = ordered.map(operation => account.indexOf(operation));
  assert.ok(
    at.every((index, i) => index >= 0 && (i === 0 || index > at[i - 1])),
    `${ordered.join(' -> ')} in order: ${trace}`
  );
  for (const operation of after) {
    assert.ok(
      account.indexOf(operation) > at[at.length - 1],
      `${operation} after ${ordered.at(-1)}: ${trace}`
    );
  }
  for (const request of requests) {
    assert.equal(request.status, status, `${request.operation}: ${trace}`);
    if (credentials || CLOUD_PROBES.has(request.operation)) {
      assert.match(request.cookie ?? '', SIGNED_IN, request.operation);
      if (request.operation !== 'session') {
        assert.equal(request.csrf, 'desktop-csrf', request.operation);
      }
    }
  }
}

function desktopCloudFixture() {
  const requests = [];
  const fixture = {
    requests,
    account: {
      id: 'fixture-user',
      email: 'lin@example.com',
      name: 'Lin',
      avatarUrl: null,
    },
    expired: false,
    offline: true,
    /** @type {string[]} The cloud workspaces that the catalog lists. */
    workspaces: [],
    /** The catalog answers wait while this is `true`. */
    catalogHeld: false,
    /** @type {Array<() => void>} */
    heldCatalogs: [],
    releaseCatalog() {
      fixture.catalogHeld = false;
      for (const answer of fixture.heldCatalogs.splice(0)) answer();
    },
    handle(req, res) {
      const { pathname } = new URL(req.url, 'http://localhost');
      if (pathname === '/fixture-desktop-session') {
        res
          .writeHead(200, {
            'Set-Cookie': [
              'affine_session=desktop; Path=/; HttpOnly; SameSite=Lax',
              'affine_user_id=fixture-user; Path=/; SameSite=Lax',
              'affine_csrf_token=desktop-csrf; Path=/; SameSite=Lax',
            ],
          })
          .end();
        return true;
      }
      if (pathname !== '/api/auth/session' && pathname !== '/graphql') {
        return false;
      }
      const reply = operation => {
        const { cookie } = req.headers;
        const { status, body } = cloudFixtureAnswer(fixture, operation, {
          cookie,
          origin: `http://${req.headers.host}`,
        });
        requests.push({
          operation,
          status,
          cookie,
          csrf: req.headers['x-affine-csrf-token'],
        });
        res.setHeader('Content-Type', 'application/json');
        // As the server does, a live HttpOnly session sets `affine_user_id` again.
        if (
          operation === 'session' &&
          status === 200 &&
          SIGNED_IN.test(cookie ?? '')
        ) {
          res.setHeader(
            'Set-Cookie',
            'affine_user_id=fixture-user; Path=/; SameSite=Lax'
          );
        }
        res.writeHead(status).end(JSON.stringify(body));
      };
      if (pathname === '/api/auth/session') {
        reply('session');
      } else {
        let body = '';
        req.setEncoding('utf8');
        req.on('data', data => {
          body += data;
        });
        req.on('end', () => {
          let operation;
          try {
            operation = JSON.parse(body).operationName;
          } catch {
            operation = 'invalid';
          }
          if (operation === 'listWorkspaces' && fixture.catalogHeld) {
            fixture.heldCatalogs.push(() => reply(operation));
          } else {
            reply(operation);
          }
        });
      }
      return true;
    },
  };
  return fixture;
}

/** @param {Awaited<ReturnType<typeof connect>>} page */
async function checkDesktopCloud(page, url, fixture) {
  const origin = new URL(url).origin;
  await page.load('Page.navigate', {
    url: origin + '/fixture-desktop-session',
  });
  // The earlier pages had no account and asked the session endpoint of the origin.
  fixture.requests.length = 0;
  await page.load('Page.navigate', { url });
  await waitFor('the offline cloud startup attempt', () =>
    fixture.requests.some(request => request.operation === 'session')
  );
  // The server answers each request with the state at its arrival, so the requests up to here
  // got the offline answer.
  const beforeOnline = fixture.requests.length;
  fixture.offline = false;
  assertCloudRequests(fixture.requests.slice(0, beforeOnline), {
    ordered: ['session'],
    status: 503,
    exact: true,
  });
  await page.evaluate("window.dispatchEvent(new Event('online'))");
  // An active account reads the workspace catalog and the notification inbox in either order.
  await waitFor('Web Desktop cloud catalog and inbox', () =>
    ['listWorkspaces', 'listNotifications'].every(operation =>
      fixture.requests
        .slice(beforeOnline)
        .some(request => request.operation === operation)
    )
  );
  assertCloudRequests(fixture.requests.slice(beforeOnline), {
    ordered: ['session', 'accountProfile'],
    after: ['listWorkspaces', 'listNotifications'],
    status: 200,
    exact: true,
    credentials: true,
  });
  // The session endpoint decides an expiry, and no catalog request follows its 401.
  const beforeExpiry = fixture.requests.length;
  fixture.expired = true;
  await page.evaluate("window.dispatchEvent(new Event('online'))");
  const expired = await waitFor('an expired Web Desktop cloud session', () =>
    fixture.requests
      .slice(beforeExpiry)
      .find(request => request.operation === 'session')
  );
  assert.equal(expired.status, 401);
  assertCloudRequests(fixture.requests.slice(beforeExpiry), {
    ordered: ['session'],
    extra: ['listNotifications'],
    status: 401,
  });
  // The same cookie session answers again: the check heals the account and reads its catalog.
  fixture.expired = false;
  const beforeHeal = fixture.requests.length;
  await page.evaluate("window.dispatchEvent(new Event('online'))");
  await waitFor('a healed Web Desktop cloud session', () =>
    ['accountProfile', 'listWorkspaces'].every(operation =>
      fixture.requests
        .slice(beforeHeal)
        .some(request => request.operation === operation)
    )
  );
  assertCloudRequests(fixture.requests.slice(beforeHeal), {
    ordered: ['session', 'accountProfile'],
    after: ['listWorkspaces'],
    extra: ['listNotifications'],
    status: 200,
  });

  const outcomes = await page.evaluate(`(async () => {
    const { createDesktopCloud } = await import('/desktop/cloud.js');
    const { openWorkspaceIdb } = await import('/src/idb-storage.js');
    const cloud = createDesktopCloud(window, location.origin, navigator.locks, async () => {});
    const openTx = IDBDatabase.prototype.transaction;
    const add = IDBObjectStore.prototype.add;
    const outcomes = [];
    for (const fault of [null, 'AbortError', 'QuotaExceededError']) {
      const id = 'copy-' + (fault || 'committed');
      let committed = false;
      IDBDatabase.prototype.transaction = function (...args) {
        const tx = openTx.apply(this, args);
        if (this.name === 'local:workspace:' + id && args[1] === 'readwrite') {
          tx.addEventListener('complete', () => { committed = true; });
        }
        return tx;
      };
      IDBObjectStore.prototype.add = function (...args) {
        const request = add.apply(this, args);
        if (this.name === 'blobData' && fault === 'AbortError') {
          this.transaction.abort();
        } else if (this.name === 'blobData' && fault === 'QuotaExceededError') {
          throw new DOMException('Storage quota reached', fault);
        }
        return request;
      };
      let result;
      try {
        const bytes = new Uint8Array([0, 1, 2]);
        await cloud.localCopy.persist(
          id, [[id, bytes], ['page', bytes]], [['blob', 'image/png', bytes]]
        );
        result = committed ? 'committed' : 'resolved before commit';
      } catch (error) {
        result = error.name;
      } finally {
        IDBDatabase.prototype.transaction = openTx;
        IDBObjectStore.prototype.add = add;
      }
      const db = await openWorkspaceIdb({ flavour: 'local', type: 'workspace', id });
      const stores = ['snapshots', 'updates', 'clocks', 'blobs', 'blobData'];
      const tx = db.transaction(stores);
      const counts = await Promise.all(stores.map(name => new Promise(resolve => {
        const count = tx.objectStore(name).count();
        count.onsuccess = () => resolve(count.result);
      })));
      db.close();
      outcomes.push([result, counts]);
    }
    return outcomes;
  })()`);
  assert.deepEqual(outcomes, [
    ['committed', [2, 0, 2, 1, 1]],
    ['AbortError', [0, 0, 0, 0, 0]],
    ['QuotaExceededError', [0, 0, 0, 0, 0]],
  ]);
  await checkDesktopReplicaWrites(page);
  assert.deepEqual(page.errors, []);

  // A browser restart drops the `affine_user_id` cookie of the browser session and keeps the
  // HttpOnly session cookie. The start asks the session endpoint first, which sets the cookie
  // again, and the account reads its catalog without a new sign-in.
  await page.evaluate("document.cookie = 'affine_user_id=; Path=/; Max-Age=0'");
  assert.doesNotMatch(
    await page.evaluate('document.cookie'),
    /(?:^|; )affine_user_id=/
  );
  const beforeRestart = fixture.requests.length;
  await page.load('Page.navigate', { url });
  await waitFor('the catalog after a browser restart', () =>
    ['accountProfile', 'listWorkspaces'].every(operation =>
      fixture.requests
        .slice(beforeRestart)
        .some(request => request.operation === operation)
    )
  );
  const restarted = fixture.requests.slice(beforeRestart);
  assertCloudRequests(restarted, {
    ordered: ['session', 'accountProfile'],
    after: ['listWorkspaces'],
    extra: ['listNotifications'],
    status: 200,
    credentials: true,
  });
  assert.equal(
    restarted.find(request => !CLOUD_PROBES.has(request.operation))?.operation,
    'session',
    'the start asks the session endpoint first'
  );
  assert.match(
    await page.evaluate('document.cookie'),
    /(?:^|; )affine_user_id=fixture-user(?:;|$)/
  );
  assert.deepEqual(page.errors, []);
  for (const name of [
    'affine_session',
    'affine_user_id',
    'affine_csrf_token',
  ]) {
    await page.send('Network.deleteCookies', { name, url: origin });
  }
  console.log(
    'Desktop cloud passed: offline recovery, cookie catalog, CSRF, expired session, local copy commit, abort and quota rollback, and a browser restart that keeps the sign-in'
  );
}

const CLOUD_WORKSPACE = 'ws-cloud-restore';

/**
 * A reload without `?workspace=` opens the cloud workspace of the last visit with its content.
 * A `?workspace=` link wins over it, and without the record a reload stays local.
 *
 * @param {Awaited<ReturnType<typeof connect>>} page
 * @param {string} url
 * @param {ReturnType<typeof desktopCloudFixture>} fixture
 * @param {number[][]} initialRoot
 * @param {(name: string, png: Buffer) => void} save
 */
async function checkDesktopCloudRestore(page, url, fixture, initialRoot, save) {
  const origin = new URL(url).origin;
  Object.assign(fixture, { offline: false, expired: false });
  fixture.workspaces = [CLOUD_WORKSPACE];
  await page.load('Page.navigate', {
    url: origin + '/fixture-desktop-session',
  });
  const recordKey = `affine:desktop:last-cloud-workspace:${origin}`;
  const record = JSON.stringify({
    version: 1,
    origin,
    userId: 'fixture-user',
    workspaceId: CLOUD_WORKSPACE,
  });
  // An earlier visit opened the cloud workspace.
  await page.evaluate(
    `localStorage.setItem(${JSON.stringify(recordKey)}, ${JSON.stringify(record)})`
  );
  const routeWorkspace = async () =>
    new URLSearchParams(await page.evaluate('location.search')).get(
      'workspace'
    );
  const cloudRoute = async () => {
    const workspace = await routeWorkspace();
    return workspace?.startsWith('cloud-') ? workspace : null;
  };
  const catalogRead = async () => {
    const before = fixture.requests.length;
    await waitFor('the cloud catalog of the start', () =>
      fixture.requests
        .slice(before)
        .some(request => request.operation === 'listWorkspaces')
    );
  };

  // The catalog has not answered yet: the page keeps its link, also across a reload.
  fixture.catalogHeld = true;
  const startRequests = fixture.requests.length;
  await page.load('Page.navigate', { url });
  await waitFor('a held catalog', () => fixture.heldCatalogs.length === 1);
  await settledFrame(page);
  assert.equal(
    await routeWorkspace(),
    null,
    'the waiting start keeps the link'
  );
  await page.load('Page.reload');
  await waitFor(
    'a held catalog after the reload',
    () => fixture.heldCatalogs.length === 2
  );
  await settledFrame(page);
  assert.equal(
    await routeWorkspace(),
    null,
    'the waiting start keeps the link'
  );
  fixture.releaseCatalog();
  const shellId = await waitFor(
    'the restored cloud workspace',
    cloudRoute
  ).catch(async error => {
    save('cloud-restore-timeout.png', (await settledFrame(page)).png);
    const state = await page.evaluate(`(async () => ({
        search: location.search,
        record: localStorage.getItem(${JSON.stringify(recordKey)}),
        databases: (await indexedDB.databases()).map(db => db.name),
      }))()`);
    const operations = fixture.requests
      .slice(startRequests)
      .map(request => `${request.operation} ${request.status}`);
    throw new Error(
      `${error.message}: ${JSON.stringify({ ...state, operations, errors: page.errors })}`
    );
  });
  const dbName = await page.evaluate(`(async () => {
    const { formatIdbName } = await import('/src/idb-storage.js');
    return formatIdbName({
      flavour: 'affine-cloud',
      type: 'workspace',
      id: ${JSON.stringify(CLOUD_WORKSPACE)},
      account: { origin: location.origin, userId: 'fixture-user' },
    });
  })()`);
  // The replica of the server has no document yet.
  const empty = await settledFrame(page);
  save('cloud-restore-empty.png', empty.png);

  // The server state reaches the replica: the documents of the main local workspace, with its
  // root under the ID of the cloud workspace. The shell is away while the store changes.
  await page.load('Page.navigate', {
    url: origin + '/fixture-desktop-session',
  });
  const pages = await page.evaluate(`(async () => {
    const read = req => new Promise((ok, fail) => {
      req.onsuccess = () => ok(req.result);
      req.onerror = () => fail(req.error);
    });
    const done = tx => new Promise((ok, fail) => {
      tx.oncomplete = () => ok();
      tx.onerror = () => fail(tx.error);
      tx.onabort = () => fail(tx.error);
    });
    const open = name => {
      const request = indexedDB.open(name);
      request.onupgradeneeded = () => request.transaction.abort();
      return read(request);
    };
    const stores = ['snapshots', 'updates'];
    const local = await open(${JSON.stringify('local:workspace:' + MAIN_WORKSPACE)});
    const rows = await Promise.all(stores.map(name =>
      read(local.transaction(name).objectStore(name).getAll())));
    local.close();
    const cloud = await open(${JSON.stringify(dbName)});
    const tx = cloud.transaction(stores, 'readwrite');
    const rename = id => id === ${JSON.stringify(MAIN_WORKSPACE)} ? ${JSON.stringify(CLOUD_WORKSPACE)} : id;
    stores.forEach((name, index) => {
      for (const row of rows[index]) {
        tx.objectStore(name).put({ ...row, docId: rename(row.docId) });
      }
    });
    await done(tx);
    cloud.close();
    return [...new Set(rows.flat().map(row => row.docId))].filter(id =>
      id !== ${JSON.stringify(MAIN_WORKSPACE)} && !id.startsWith('db$') && !id.startsWith('userdata$'));
  })()`);
  let titled;
  for (const id of pages) {
    if ((await documentText(page, MAIN_WORKSPACE, id)).title === TITLE) {
      titled = id;
      break;
    }
  }
  assert.ok(titled, 'the main local workspace holds the persisted page');

  // A reload of `/desktop/` without a workspace opens the same cloud workspace again, with
  // the documents of its replica.
  const reload = catalogRead();
  await page.load('Page.navigate', { url });
  await reload;
  assert.equal(
    await waitFor('the cloud workspace after the reload', cloudRoute),
    shellId
  );
  const restored = await settledFrame(page);
  save('cloud-restore.png', restored.png);
  const listed = differentPixelRatio(
    empty.img,
    restored.img,
    [260, 90, 1270, 790]
  );
  assert.ok(
    listed > 0.01,
    `the restored workspace lists the replica documents (${(listed * 100).toFixed(2)}% changed)`
  );
  assert.equal(
    await page.evaluate(`localStorage.getItem(${JSON.stringify(recordKey)})`),
    record
  );

  // A link of a page of the cloud workspace opens that page, also after a reload.
  const docLink = `?theme=light&workspace=${shellId}&doc=${titled}`;
  const linkedDoc = catalogRead();
  await page.load('Page.navigate', { url: new URL(docLink, url).href });
  await linkedDoc;
  let docFrame;
  for (const step of ['link', 'reload']) {
    if (step === 'reload') {
      const reloaded = catalogRead();
      await page.load('Page.reload');
      await reloaded;
    }
    docFrame = await waitFor(`the cloud page of the ${step}`, async () => {
      const frame = await settledFrame(page);
      return differentPixelRatio(
        restored.img,
        frame.img,
        [260, 90, 1270, 790]
      ) > 0.01
        ? frame
        : null;
    });
    await commitFrame(page);
    assert.equal(await page.evaluate('location.search'), docLink, step);
  }
  save('cloud-restore-doc.png', docFrame.png);
  await checkLateCloudDocument(
    page,
    url,
    dbName,
    shellId,
    titled,
    initialRoot,
    save
  );

  // A link of a local workspace wins over the record.
  const linked = catalogRead();
  await page.load('Page.navigate', {
    url: `${url}&workspace=${MAIN_WORKSPACE}`,
  });
  await linked;
  await settledFrame(page);
  assert.equal(await routeWorkspace(), MAIN_WORKSPACE);

  // Without the record, as after a switch back to a local workspace, a reload stays local.
  await page.evaluate(`localStorage.removeItem(${JSON.stringify(recordKey)})`);
  const local = catalogRead();
  await page.load('Page.navigate', { url });
  await local;
  await settledFrame(page);
  assert.equal(await cloudRoute(), null);
  assert.deepEqual(page.errors, []);

  fixture.workspaces = [];
  for (const name of [
    'affine_session',
    'affine_user_id',
    'affine_csrf_token',
  ]) {
    await page.send('Network.deleteCookies', { name, url: origin });
  }
  console.log(
    'Desktop cloud restore passed: reload reopens the last cloud workspace with its documents, a link wins, and no record stays local'
  );
}

/**
 * Replaces the `/socket.io/` WebSocket of `win` with a server that holds the content of the
 * document `root` until `win.cloudRestoreSocket.releaseRoot()`. Until then a load of the root
 * gets an empty answer at once, so no ACK waits on the test. The release sends all frames of
 * the root as one broadcast to each open socket. After it, a load of the root gets its frames.
 * Other documents get their frames at once. `frames` maps a document ID to base64 V1 updates.
 * The page runs this function as source text, so it uses only its parameters and globals.
 *
 * @param {any} win
 * @param {string} root
 * @param {Record<string, string[]>} frames
 */
export function installCloudRestoreSocket(win, root, frames) {
  const realSocket = win.WebSocket;
  /** @type {any[]} */
  const sockets = [];
  let rootReleased = false;
  const state = (win.cloudRestoreSocket = {
    loads: [],
    /** @type {Array<Record<string, unknown>>} */
    log: [],
    releaseRoot() {
      rootReleased = true;
      const open = sockets.filter(
        socket => socket.readyState === realSocket.OPEN
      );
      state.log.push({
        event: 'release',
        generations: open.map(socket => socket.generation),
        at: performance.now(),
      });
      for (const socket of open) {
        socket.receive(
          '42' +
            JSON.stringify([
              'space:broadcast-doc-updates',
              {
                spaceType: 'workspace',
                spaceId: root,
                docId: root,
                updates: frames[root],
                timestamp: 2,
              },
            ])
        );
      }
    },
  });
  class CloudSocket extends EventTarget {
    readyState = realSocket.CONNECTING;
    constructor() {
      super();
      this.generation = sockets.push(this);
      state.log.push({
        event: 'socket',
        generation: this.generation,
        at: performance.now(),
      });
      queueMicrotask(() => {
        if (this.readyState !== realSocket.CONNECTING) return;
        this.readyState = realSocket.OPEN;
        this.dispatchEvent(new Event('open'));
        this.receive(
          '0{"sid":"fixture","upgrades":[],"pingInterval":25000,"pingTimeout":20000}'
        );
      });
    }
    close() {
      this.readyState = realSocket.CLOSED;
      state.log.push({
        event: 'close',
        generation: this.generation,
        at: performance.now(),
      });
      this.dispatchEvent(new Event('close'));
    }
    receive(data) {
      this.dispatchEvent(new MessageEvent('message', { data }));
    }
    send(packet) {
      if (this.readyState !== realSocket.OPEN) return;
      if (packet.startsWith('40')) {
        this.receive('40{"sid":"fixture"}');
        return;
      }
      const match = /^42(\d+)(\[.*)$/.exec(packet);
      if (!match) return;
      const [event, request] = JSON.parse(match[2]);
      const answer = data =>
        this.receive('43' + match[1] + JSON.stringify([{ data }]));
      if (event === 'space:join-batch') {
        answer({ clientId: 'fixture', success: true, protocolVersion: 1 });
      } else if (event === 'space:load-doc') {
        const { docId } = request;
        const held = docId === root && !rootReleased;
        state.loads.push(docId);
        state.log.push({
          event: 'load-doc',
          generation: this.generation,
          ack: Number(match[1]),
          docId,
          held,
          at: performance.now(),
        });
        // An empty V1 update and an empty state vector: the replica keeps what it has.
        const [missing = 'AAA=', ...updates] = held
          ? []
          : (frames[docId] ?? []);
        answer({ missing, state: 'AA==', timestamp: 1 });
        if (updates.length) {
          this.receive(
            '42' +
              JSON.stringify([
                'space:broadcast-doc-updates',
                { ...request, updates, timestamp: 2 },
              ])
          );
        }
      } else if (event === 'space:push-doc-update') {
        answer({ accepted: true, timestamp: 3, created: true });
      } else {
        answer({});
      }
    }
  }
  /** @param {string} url */
  function RestoreWebSocket(url) {
    return new URL(url).pathname === '/socket.io/'
      ? new CloudSocket()
      : new realSocket(url);
  }
  RestoreWebSocket.prototype = CloudSocket.prototype;
  for (const name of ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED']) {
    RestoreWebSocket[name] = realSocket[name];
  }
  win.WebSocket = RestoreWebSocket;
}

/**
 * Reports whether the log of `installCloudRestoreSocket` has a load of `docId` after the last
 * release of the root, on a socket that took the release, and no load of `docId` before it.
 *
 * @param {Array<Record<string, any>>} log
 * @param {string} docId
 */
export function hasDocLoadAfterRelease(log, docId) {
  const release = log.findLastIndex(entry => entry.event === 'release');
  if (release < 0) return false;
  const loadsDoc = entry => entry.event === 'load-doc' && entry.docId === docId;
  if (log.slice(0, release).some(loadsDoc)) return false;
  const { generations } = log[release];
  return log
    .slice(release + 1)
    .some(entry => loadsDoc(entry) && generations.includes(entry.generation));
}

/**
 * The ID and the path of the current entry of a `Page.getNavigationHistory` result.
 *
 * @param {{ currentIndex: number, entries: Array<{ id: number, url: string }> }} history
 */
export function currentHistoryEntry({ currentIndex, entries }) {
  const { id, url } = entries[currentIndex];
  return { id, pathname: new URL(url).pathname };
}

/**
 * Hold the root on the document socket while Chromium runs the real workspace host.
 */
async function checkLateCloudDocument(
  page,
  url,
  dbName,
  shellId,
  docId,
  initialRoot,
  save
) {
  const localDb = 'local:workspace:' + MAIN_WORKSPACE;
  const encode = async id =>
    (await readStoreRows(page, localDb, id)).map(bytes =>
      Buffer.from(bytes).toString('base64')
    );
  const frames = {
    [CLOUD_WORKSPACE]: await encode(MAIN_WORKSPACE),
    [docId]: await encode(docId),
  };
  const { identifier } = await page.send(
    'Page.addScriptToEvaluateOnNewDocument',
    {
      source: `(${installCloudRestoreSocket})(window, ${JSON.stringify(CLOUD_WORKSPACE)}, ${JSON.stringify(frames)});`,
    }
  );
  const link = `?theme=light&workspace=${shellId}&doc=${docId}`;
  const fixturePage = new URL('/fixture-desktop-session', url).href;
  const resetReplica = async () => {
    await page.load('Page.navigate', { url: fixturePage });
    await page.evaluate(`new Promise((resolve, reject) => {
      const request = indexedDB.deleteDatabase(${JSON.stringify(dbName)});
      request.onsuccess = () => resolve();
      request.onerror = () => reject(request.error);
      request.onblocked = () => reject(new Error('The cloud replica is still open'));
    })`);
  };
  /** Throws `error` with the socket log, the route, the replica root, and the last frame. */
  const failWithDiagnostics = async (error, leaves) => {
    let diagnostics;
    try {
      const name = `cloud-late-${leaves ? 'left' : 'opened'}-failure.png`;
      save(name, await page.shot());
      const rows = await readStoreRows(page, dbName, CLOUD_WORKSPACE);
      diagnostics = {
        leaves,
        frame: name,
        ...(await page.evaluate(`({
          search: location.search,
          now: performance.now(),
          socket: window.cloudRestoreSocket ?? null,
        })`)),
        replicaRoot: {
          frames: rows.length,
          hasDoc: rows.some(bytes => Buffer.from(bytes).includes(docId)),
        },
        errors: page.errors,
      };
    } catch (reason) {
      diagnostics = {
        leaves,
        unavailable: String(reason),
        errors: page.errors,
      };
    }
    throw new Error(
      `${String(error)}\nLate cloud document diagnostics\n${JSON.stringify(diagnostics)}`,
      { cause: error }
    );
  };
  try {
    for (const leaves of [false, true]) {
      try {
        await checkLateRoot(leaves);
      } catch (error) {
        await failWithDiagnostics(error, leaves);
      }
    }
    await resetReplica();
  } finally {
    await page.send('Page.removeScriptToEvaluateOnNewDocument', { identifier });
  }

  /** @param {boolean} leaves */
  async function checkLateRoot(leaves) {
    await resetReplica();
    if (leaves) {
      // The initial root supports local edits while the later page is still absent.
      await page.evaluate(`(async () => {
        const { createIdbWorkspaceStorage } = await import('/src/idb-storage.js');
        const docId = ${JSON.stringify(CLOUD_WORKSPACE)};
        const storage = createIdbWorkspaceStorage({
          flavour: 'affine-cloud',
          type: 'workspace',
          id: docId,
          account: { origin: location.origin, userId: 'fixture-user' },
          desktopReplica: true,
        });
        await storage.open();
        try {
          await storage.writeDocOpsNow(${JSON.stringify(initialRoot)}.map(bytes => ({
            docId, bin: Uint8Array.from(bytes),
          })));
        } finally {
          storage.close();
        }
      })()`);
    }
    await page.load('Page.navigate', { url: new URL(link, url).href });
    for (const step of ['link', 'reload']) {
      if (step === 'reload') await page.load('Page.reload');
      await waitFor('the mounted replica asking for its root', () =>
        page.evaluate(
          `window.cloudRestoreSocket.loads.includes(${JSON.stringify(CLOUD_WORKSPACE)})`
        )
      );
      await settledFrame(page);
      assert.equal(await page.evaluate('location.search'), link, step);
    }
    let chosen;
    if (leaves) {
      await page.click(CLICKS['desktop.sidebar.new_page']);
      chosen = await routeDoc(page, shellId, docId);
    }
    await page.evaluate('window.cloudRestoreSocket.releaseRoot()');
    await waitFor('the delivered root in the replica', async () => {
      const rows = await readStoreRows(page, dbName, CLOUD_WORKSPACE);
      return rows.some(bytes => Buffer.from(bytes).includes(docId));
    });
    if (!leaves) {
      // The socket that took the root asks for the document of the link.
      await waitFor('the restored document subscription', async () => {
        const log = await page.evaluate('window.cloudRestoreSocket.log');
        return hasDocLoadAfterRelease(log, docId);
      });
      await waitFor(
        'the restored document content',
        async () =>
          (await documentText(page, CLOUD_WORKSPACE, docId, dbName)).title ===
          TITLE
      );
    }
    const frame = await settledFrame(page);
    assert.equal(
      await page.evaluate('location.search'),
      leaves ? `?theme=light&workspace=${shellId}&doc=${chosen}` : link
    );
    save(`cloud-late-${leaves ? 'left' : 'opened'}.png`, frame.png);
  }
}

/** @param {Awaited<ReturnType<typeof connect>>} page */
async function checkDesktopReplicaWrites(page) {
  const errorsBefore = page.errors.length;
  await page.evaluate(`(async () => {
    const { createDesktopCloud } = await import('/desktop/cloud.js');
    const cloud = createDesktopCloud(window, location.origin, navigator.locks, async () => {});
    const open = () => cloud.openWorkspace(location.origin, 'fixture-user', 'replica-write-test');
    const replica = await open();
    const add = IDBObjectStore.prototype.add;
    const remove = IDBObjectStore.prototype.delete;
    let quota = false;
    let abortDelete = false;
    let failures = 0;
    IDBObjectStore.prototype.add = function (value, ...rest) {
      const request = add.call(this, value, ...rest);
      if (quota && this.name === 'updates' && value.docId === 'page') {
        quota = false;
        failures++;
        throw new DOMException('Test quota reached', 'QuotaExceededError');
      }
      return request;
    };
    IDBObjectStore.prototype.delete = function (...args) {
      const request = remove.apply(this, args);
      if (abortDelete && this.name === 'clocks' && args[0] === 'remove') {
        abortDelete = false;
        failures++;
        this.transaction.abort();
      }
      return request;
    };
    window.desktopReplicaTest = {
      async readPage() {
        const [frames] = await replica.loadDoc('page');
        return frames.map(frame => [...frame]);
      },
      write(value) {
        replica.persist([{ docId: 'page', bin: Uint8Array.of(value), local: true }], []);
      },
      writeWithQuota() {
        quota = true;
        this.write(2);
      },
      writeWithDelete() {
        abortDelete = true;
        replica.persist([{ docId: 'remove', delete: true }], []);
      },
      seedDelete() {
        replica.persist([{ docId: 'remove', bin: Uint8Array.of(5), local: true }], []);
      },
      pending: replica.hasPendingStorage,
      failed: replica.storageFailed,
      failures: () => failures,
      async reopen() {
        replica.close();
        return open();
      },
      restore() {
        replica.close();
        IDBObjectStore.prototype.add = add;
        IDBObjectStore.prototype.delete = remove;
      },
    };
  })()`);
  try {
    await page.evaluate('desktopReplicaTest.write(1)');
    await waitFor('first replica commit', () =>
      page.evaluate('!desktopReplicaTest.pending()')
    );
    await page.evaluate('desktopReplicaTest.writeWithQuota()');
    await waitFor('paused quota write', () =>
      page.evaluate(
        'desktopReplicaTest.failed() && desktopReplicaTest.pending()'
      )
    );
    assert.deepEqual(await page.evaluate('desktopReplicaTest.readPage()'), [
      [1],
    ]);
    await page.evaluate('desktopReplicaTest.write(3)');
    await waitFor('quota replay and next write to commit', () =>
      page.evaluate(
        '!desktopReplicaTest.pending() && !desktopReplicaTest.failed()'
      )
    );
    await page.evaluate('desktopReplicaTest.seedDelete()');
    await waitFor('document to delete', () =>
      page.evaluate('!desktopReplicaTest.pending()')
    );
    await page.evaluate('desktopReplicaTest.writeWithDelete()');
    await waitFor('failed delete to replay', () =>
      page.evaluate(
        'desktopReplicaTest.failures() === 2 && !desktopReplicaTest.pending()'
      )
    );
    const state = await page.evaluate(`(async () => {
      const replica = window.reopenedDesktopReplica = await desktopReplicaTest.reopen();
      const [frames, writes] = await replica.loadDoc('page');
      const [removed, , deletes, tombstone] = await replica.loadDoc('remove');
      window.firstReplicaWrites = writes;
      window.firstReplicaDeletes = deletes;
      return {
        startup: replica.frames(),
        frames: frames.map(frame => [...frame]),
        removed: removed.length,
        tombstone,
        pending: replica.unpushedDocs(),
        deleted: replica.pendingDeletes(),
        failed: replica.storageFailed(),
      };
    })()`);
    assert.deepEqual(state, {
      startup: [],
      frames: [[1], [2], [3]],
      removed: 0,
      tombstone: true,
      pending: ['page'],
      deleted: ['remove'],
      failed: false,
    });

    // A receipt clears the writers from this cold snapshot only. A newer writer
    // can commit another frame before that receipt arrives.
    await page.evaluate(`(async () => {
      const { createDesktopCloud } = await import('/desktop/cloud.js');
      const cloud = createDesktopCloud(window, location.origin, navigator.locks, async () => {});
      const open = () => cloud.openWorkspace(location.origin, 'fixture-user', 'replica-write-test');
      window.nextDesktopReplica = await open();
      window.openTestDesktopReplica = open;
      window.staleDeleteReplica = await open();
      nextDesktopReplica.persist([
        { docId: 'page', bin: Uint8Array.of(4), local: true },
        { docId: 'remove', bin: Uint8Array.of(7), local: true, recreate: true },
      ], []);
    })()`);
    await waitFor('another writer to commit', () =>
      page.evaluate('!nextDesktopReplica.hasPendingStorage()')
    );
    await page.evaluate(
      "reopenedDesktopReplica.persist([], [['page', firstReplicaWrites]], [['remove', firstReplicaDeletes]])"
    );
    await waitFor('first writer receipt to commit', () =>
      page.evaluate('!reopenedDesktopReplica.hasPendingStorage()')
    );
    const pendingAfterAck = await page.evaluate(`(async () => {
      reopenedDesktopReplica.close();
      nextDesktopReplica.close();
      const replica = window.receiptDesktopReplica = await openTestDesktopReplica();
      const [recreated] = await replica.loadDoc('remove');
      return [replica.unpushedDocs(), replica.pendingDeletes(), [...recreated[0]]];
    })()`);
    assert.deepEqual(pendingAfterAck, [['page', 'remove'], [], [7]]);
    await page.evaluate(`(async () => {
      const replica = window.latestDesktopReplica = await openTestDesktopReplica();
      replica.persist([
        { docId: 'page', bin: Uint8Array.of(5), local: true },
        { docId: 'remove', delete: true },
      ], []);
    })()`);
    await waitFor('writer to commit before a second snapshot', () =>
      page.evaluate('!latestDesktopReplica.hasPendingStorage()')
    );
    await page.evaluate(`(async () => {
      receiptDesktopReplica.close();
      window.receiptDesktopReplica = await openTestDesktopReplica();
      const [, writes] = await receiptDesktopReplica.loadDoc('page');
      window.olderReplicaWrites = writes;
      latestDesktopReplica.persist([{ docId: 'page', bin: Uint8Array.of(6), local: true }], []);
    })()`);
    await waitFor('same writer to commit a newer version', () =>
      page.evaluate('!latestDesktopReplica.hasPendingStorage()')
    );
    await page.evaluate(
      "receiptDesktopReplica.persist([], [['page', olderReplicaWrites]])"
    );
    await waitFor('older receipt to commit', () =>
      page.evaluate('!receiptDesktopReplica.hasPendingStorage()')
    );
    await page.evaluate(
      "staleDeleteReplica.persist([], [], [['remove', firstReplicaDeletes]])"
    );
    await waitFor('old deletion receipt to commit', () =>
      page.evaluate('!staleDeleteReplica.hasPendingStorage()')
    );
    const pendingAfterOldReceipt = await page.evaluate(`(async () => {
      receiptDesktopReplica.close();
      latestDesktopReplica.close();
      window.receiptDesktopReplica = await openTestDesktopReplica();
      return [receiptDesktopReplica.unpushedDocs(), receiptDesktopReplica.pendingDeletes()];
    })()`);
    assert.deepEqual(pendingAfterOldReceipt, [['page'], ['remove']]);
    await page.evaluate(`(async () => {
      const [[, writes], [, , deletes]] = await receiptDesktopReplica.loadDocs(['page', 'remove']);
      receiptDesktopReplica.persist([], [['page', writes]], [['remove', deletes]]);
    })()`);
    await waitFor('latest receipt to commit', () =>
      page.evaluate('!receiptDesktopReplica.hasPendingStorage()')
    );
    const durable = await page.evaluate(`(async () => {
      receiptDesktopReplica.close();
      const replica = await openTestDesktopReplica();
      try {
        const [frames] = await replica.loadDoc('page');
        const [removed, , , tombstone] = await replica.loadDoc('remove');
        return [
          replica.unpushedDocs(),
          replica.pendingDeletes(),
          frames.map(frame => [...frame]),
          removed.length,
          tombstone,
        ];
      } finally {
        replica.close();
      }
    })()`);
    assert.deepEqual(durable, [
      [],
      [],
      [[1], [2], [3], [4], [5], [6]],
      0,
      true,
    ]);
  } finally {
    await page.evaluate(`(() => {
      desktopReplicaTest.restore();
      window.reopenedDesktopReplica?.close();
      window.nextDesktopReplica?.close();
      window.receiptDesktopReplica?.close();
      window.latestDesktopReplica?.close();
      window.staleDeleteReplica?.close();
    })()`);
  }
  const failures = page.errors.splice(errorsBefore);
  assert.equal(failures.length, 1);
  assert.match(failures[0], /^IndexedDB write failed and is written again/u);
  console.log(
    'Desktop cloud replica passed: 3/3 frames after quota recovery, aborted delete replayed, tombstone survived reopen, and stale receipts preserved newer writes and deletes'
  );
}

function publicDocumentFixture() {
  const workspace = '/api/workspaces/public-fixture';
  const blob = createHash('sha256').update(publicImage).digest('base64url');
  const requests = [];
  const fixture = {
    requests,
    revoked: false,
    handle(req, res) {
      const url = new URL(req.url, 'http://localhost');
      if (url.pathname === '/fixture-cookie') {
        res.writeHead(200, {
          'Set-Cookie':
            'affine_session=fixture; Path=/; HttpOnly; SameSite=Lax',
        });
        res.end();
        return true;
      }
      if (!url.pathname.startsWith(`${workspace}/`)) return false;
      const { method, headers } = req;
      const { pathname, searchParams } = url;
      requests.push({
        method,
        pathname,
        query: url.search,
        cookie: headers.cookie,
        authorization: headers.authorization,
        csrf: headers['x-csrf-token'] ?? headers['x-affine-csrf-token'],
      });
      const doc = pathname.split('/')[5];
      if (pathname === `${workspace}/blobs/v1/${blob}`) {
        assert.equal(searchParams.get('sourceType'), 'currentDoc');
        if (searchParams.get('docId') === 'atlas' && !fixture.revoked) {
          res.writeHead(200, { 'Content-Type': 'image/png' }).end(publicImage);
        } else {
          res.writeHead(404).end();
        }
      } else if (
        Object.hasOwn(publicPages, doc) &&
        !(doc === 'atlas' && fixture.revoked)
      ) {
        if (pathname.endsWith('/root-doc')) {
          res.writeHead(404, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ name: 'DOC_NOT_FOUND' }));
        } else {
          res.writeHead(200, { 'Publish-Mode': 'page' });
          res.end(method === 'HEAD' ? undefined : publicPages[doc]);
        }
      } else {
        res.writeHead(404).end();
      }
      return true;
    },
  };
  return fixture;
}

/** @param {Awaited<ReturnType<typeof connect>>} page */
async function checkPublicReader(page, desktopUrl, fixture, save) {
  const origin = new URL(desktopUrl).origin;
  const share = doc => `${origin}/workspace/public-fixture/${doc}`;
  await page.load('Page.navigate', { url: `${origin}/fixture-cookie` });
  await page.send('Network.enable');
  const { cookies } = await page.send('Network.getCookies', { urls: [origin] });
  assert.ok(
    cookies.some(cookie => cookie.name === 'affine_session' && cookie.httpOnly)
  );

  await page.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-color-scheme', value: 'light' }],
  });
  await page.send('Page.addScriptToEvaluateOnNewDocument', {
    source: `
      window.privateIdbAccesses = 0;
      const privateIdb = window.indexedDB;
      Object.defineProperty(window, 'indexedDB', {
        get() {
          window.privateIdbAccesses++;
          return privateIdb;
        }
      });
      window.pendingIntent = JSON.stringify({
        payload: { kind: 'sign-in', email: 'lin@example.com' },
        expiresAt: Date.now() + 60_000,
      });
      sessionStorage.setItem('affine:auth-intent', window.pendingIntent);
    `,
  });
  async function open(doc) {
    fixture.requests.length = 0;
    await page.load('Page.navigate', { url: share(doc) });
    assert.equal(await page.evaluate('location.href'), share(doc));
  }
  const verifyPrivateIsolation = async () => {
    assert.equal(await page.evaluate('window.privateIdbAccesses'), 0);
    assert.equal(
      await page.evaluate(
        "sessionStorage.getItem('affine:auth-intent') === window.pendingIntent"
      ),
      true
    );
    for (const request of fixture.requests) {
      assert.ok(['GET', 'HEAD'].includes(request.method), request.method);
      assert.equal(request.cookie, undefined, request.pathname);
      assert.equal(request.authorization, undefined, request.pathname);
      assert.equal(request.csrf, undefined, request.pathname);
    }
    assert.deepEqual(page.errors, []);
    assert.deepEqual(page.cspIssues, []);
  };
  const blue = (r, g, b) => r < 60 && g > 70 && g < 125 && b > 175;
  const imageBox = [275, 150, 1005, 600];
  const bodyBox = [280, 100, 660, 190];
  await open('atlas');
  const atlas = await waitFor('public title, paragraph and image', async () => {
    if (await bootOverlayPending(page)) return null;
    const png = await page.shot();
    const img = decodePng(png);
    return matching(img, imageBox, blue).length > 5000 &&
      matching(img, bodyBox, isDark).length > 150
      ? { png, img }
      : null;
  });
  assert.deepEqual(
    fixture.requests.map(r => r.method),
    ['GET', 'GET', 'GET']
  );
  await verifyPrivateIsolation();
  save('public-atlas.png', atlas.png);

  await open('harbor');
  const harbor = await waitFor(
    'the second public page after its anonymous HEAD',
    async () => {
      if (!fixture.requests.some(r => r.method === 'HEAD')) return null;
      if (await bootOverlayPending(page)) return null;
      const png = await page.shot();
      const img = decodePng(png);
      return matching(img, bodyBox, isDark).length > 150 &&
        differentPixelRatio(atlas.img, img, bodyBox) > 0.01
        ? { png, img }
        : null;
    }
  );
  assert.equal(matching(harbor.img, imageBox, blue).length, 0);
  assert.deepEqual(
    fixture.requests.map(r => r.method),
    ['GET', 'GET', 'GET', 'HEAD']
  );
  await verifyPrivateIsolation();
  save('public-harbor.png', harbor.png);

  fixture.revoked = true;
  await open('atlas');
  const revoked = await waitFor(
    'the revoked page message after HTTP 404',
    async () => {
      if (fixture.requests.length !== 1) return null;
      if (await bootOverlayPending(page)) return null;
      const png = await page.shot();
      const img = decodePng(png);
      return matching(img, [410, 285, 880, 515], isDark).length > 400 &&
        matching(img, bodyBox, isDark).length === 0
        ? png
        : null;
    }
  );
  assert.deepEqual(
    fixture.requests.map(r => r.method),
    ['GET']
  );
  await verifyPrivateIsolation();
  save('public-revoked.png', revoked);
  console.log(
    'Desktop public reader passed: two links, inline image, HTTP 404, anonymous GET and HEAD, zero IndexedDB and CSP violations'
  );
}

/**
 * Follows the CDP events of a navigation of the main frame `frameId` to `url`. The first
 * commit of that URL with a loader other than `previous` names the navigation, and only the
 * `load` lifecycle event of that loader sets `loaded`.
 *
 * @param {{ frameId: string, previous: string, url: string }} navigation
 */
export function watchMainFrameLoad({ frameId, previous, url }) {
  const watch = {
    /** @type {string | null} The loader of the navigation, once it committed. */
    loaderId: null,
    loaded: false,
    /** @param {{ method: string, params: any }} msg */
    observe({ method, params }) {
      if (
        method === 'Page.frameNavigated' &&
        watch.loaderId === null &&
        params.frame.id === frameId &&
        params.frame.url === url &&
        params.frame.loaderId !== previous
      ) {
        watch.loaderId = params.frame.loaderId;
      } else if (
        method === 'Page.lifecycleEvent' &&
        params.name === 'load' &&
        params.frameId === frameId &&
        watch.loaderId !== null &&
        params.loaderId === watch.loaderId
      ) {
        watch.loaded = true;
      }
    },
  };
  return watch;
}

/** Check both Back buttons and the same-origin history path. */
async function checkPublicBack(debugPort, browser, desktopUrl, fixture, save) {
  const home = new URL('/desktop/', desktopUrl);
  const share = new URL('/workspace/public-fixture/atlas', home).href;
  for (const { name, revoked, fromDesktop } of [
    { name: 'direct', revoked: false, fromDesktop: false },
    { name: 'revoked', revoked: true, fromDesktop: false },
    { name: 'history', revoked: false, fromDesktop: true },
  ]) {
    let page = await connect(debugPort);
    /** @type {ReturnType<typeof watchMainFrameLoad> | undefined} */
    let watch;
    let stage = 'open';
    try {
      fixture.revoked = revoked;
      fixture.requests.length = 0;
      await page.send('Page.addScriptToEvaluateOnNewDocument', {
        source: `
          window.privateIdbAccesses = 0;
          const privateIdb = window.indexedDB;
          Object.defineProperty(window, 'indexedDB', {
            get() {
              window.privateIdbAccesses++;
              return privateIdb;
            }
          });
        `,
      });
      let expectedEntry;
      let expectedPathname;
      if (fromDesktop) {
        await page.load('Page.navigate', { url: desktopUrl });
        await settledFrame(page);
        // Back returns to this entry, whose path can differ from `home` (`/desktop`).
        ({ id: expectedEntry, pathname: expectedPathname } =
          currentHistoryEntry(await page.send('Page.getNavigationHistory')));
        // A navigation of the page itself, so the browser sends no referrer. Its load is the
        // `load` lifecycle event of the loader that commits `share` in the main frame.
        stage = 'share navigation';
        const { frameTree } = await page.send('Page.getFrameTree');
        await page.send('Page.setLifecycleEventsEnabled', { enabled: true });
        const loadWatch = watchMainFrameLoad({
          frameId: frameTree.frame.id,
          previous: frameTree.frame.loaderId,
          url: share,
        });
        watch = loadWatch;
        const stopWatch = page.onEvent(loadWatch.observe);
        try {
          await page.send('Runtime.evaluate', {
            expression: `location.assign(${JSON.stringify(share)})`,
          });
          await waitFor('the load of the share page', () => loadWatch.loaded);
        } finally {
          stopWatch();
        }
        stage = 'share boot';
        await waitFor(
          'the share page to remove its boot overlay',
          async () => !(await bootOverlayPending(page))
        );
        stage = 'share requests';
        await waitFor('the anonymous document and blob requests', () =>
          fixture.requests.some(request => request.pathname.includes('/blobs/'))
        );
        assert.equal(await page.evaluate('document.referrer'), '');
      } else {
        await page.load('Page.navigate', { url: share });
      }
      stage = 'Back button';
      const back = await waitFor(
        `${name} public Back button to render`,
        async () => {
          if (await bootOverlayPending(page)) return null;
          const img = decodePng(await page.shot());
          if (revoked) {
            const button = matching(
              img,
              [450, 380, 830, 530],
              (r, g, b) => r < 80 && g > 100 && b > 190
            );
            if (button.length < 1000) return null;
            const [x0, y0, x1, y1] = bounds(button);
            return [(x0 + x1) / 2, (y0 + y1) / 2];
          }
          const image = matching(
            img,
            [350, 200, 850, 450],
            (r, g, b) => r < 60 && g > 70 && g < 125 && b > 175
          );
          return image.length > 5000 ? [45, 23] : null;
        }
      );
      assert.equal(await page.evaluate('window.privateIdbAccesses'), 0);
      stage = 'Back click';
      await page.click(back);
      await waitFor(`${name} Back to open the desktop`, async () => {
        try {
          const history = await page.send('Page.getNavigationHistory');
          const current = history.entries[history.currentIndex];
          if (expectedEntry !== undefined) return current?.id === expectedEntry;
          return (
            current?.url &&
            new URL(current.url).pathname === home.pathname &&
            !history.entries.some(entry => entry.url === share)
          );
        } catch (error) {
          // The page can have no active renderer while the navigation commits.
          if (error.message.endsWith('Not attached to an active page'))
            return false;
          throw error;
        }
      });
      if (fromDesktop) {
        // The restored history entry can use a different renderer on the same target.
        const { target, ws, errors, cspIssues } = page;
        const detached = new Promise(resolve => {
          ws.addEventListener('close', resolve, { once: true });
        });
        ws.close();
        await detached;
        page = await connect(debugPort, target, errors, cspIssues);
        await page.send('Page.bringToFront');
        const history = await page.send('Page.getNavigationHistory');
        assert.equal(history.entries[history.currentIndex].id, expectedEntry);
        stage = 'restored desktop';
        await waitFor(
          'the restored desktop route without its boot overlay',
          async () =>
            (await page.evaluate('location.pathname')) === expectedPathname &&
            !(await bootOverlayPending(page))
        );
      }
      stage = 'desktop frame';
      const frame = await settledFrame(page);
      if (!fromDesktop) {
        assert.ok(await page.evaluate('window.privateIdbAccesses > 0'));
      }
      await waitFor(
        'the desktop to open a seeded IndexedDB workspace',
        async () => {
          const stored = await readStore(page, MAIN_WORKSPACE);
          return stored?.length > 0;
        }
      );
      assert.deepEqual(page.errors, []);
      assert.deepEqual(page.cspIssues, []);
      save(`public-back-${name}.png`, frame.png);
      console.log(`Desktop public Back passed for ${name}`);
    } catch (error) {
      await failWithPublicBackDiagnostics(page, error, {
        name,
        stage,
        loaderId: watch?.loaderId ?? null,
        requests: fixture.requests,
        save,
      });
    } finally {
      await closePage(browser, page);
    }
  }
  fixture.revoked = false;
  console.log(
    'Desktop public Back passed: direct, revoked, and same-origin history'
  );
}

/**
 * Throws `error` with the URL, the boot overlay, the fixture requests, the last frame, and
 * the page errors of a failed public Back check.
 *
 * @param {Awaited<ReturnType<typeof connect>>} page
 * @param {unknown} error
 * @param {{ name: string, stage: string, loaderId: string | null, requests: object[], save: (name: string, png: Buffer) => void }} context
 */
async function failWithPublicBackDiagnostics(
  page,
  error,
  { name, stage, loaderId, requests, save }
) {
  /** @type {Record<string, unknown>} */
  const diagnostics = { name, stage, loaderId, requests, errors: page.errors };
  try {
    const frame = `public-back-${name}-failure.png`;
    save(frame, await page.shot());
    Object.assign(diagnostics, {
      frame,
      url: await page.evaluate('location.href'),
      boot: await page.evaluate(
        "document.getElementById('boot')?.dataset?.state ?? (document.getElementById('boot') ? 'loading' : null)"
      ),
      mainFrame: (await page.send('Page.getFrameTree')).frameTree.frame,
    });
  } catch (reason) {
    diagnostics.unavailable = String(reason);
  }
  throw new Error(
    `${String(error)}\nPublic Back diagnostics\n${JSON.stringify(diagnostics)}`,
    { cause: error }
  );
}

/** @param {Awaited<ReturnType<typeof connect>>} page */
async function checkPublicReconnect(page, desktopUrl, fixture, save) {
  const url = new URL('/workspace/public-fixture/atlas', desktopUrl).href;
  fixture.requests.length = 0;
  const network = { latency: 0, downloadThroughput: -1, uploadThroughput: -1 };
  await page.send('Network.overrideNetworkState', {
    ...network,
    offline: true,
  });
  await page.send('Page.addScriptToEvaluateOnNewDocument', {
    source: `
      window.readerClockReads = [];
      window.publicRequestTimes = [];
      const now = Date.now;
      Date.now = () => {
        if (window.readerClockMs === undefined) return now();
        window.readerClockReads.push(window.readerClockMs);
        return window.readerClockMs;
      };
      const fetch = window.fetch.bind(window);
      window.fetch = (url, options) => {
        if (window.readerClockMs !== undefined && new URL(url, location.href).pathname.startsWith('/api/')) {
          window.publicRequestTimes.push(window.readerClockReads.at(-1));
          window.readerClockReads.length = 0;
          window.readerClockMs += 1;
        }
        return fetch(url, options);
      };
    `,
  });
  const failures = [];
  const pause = event => {
    const message = JSON.parse(String(event.data));
    if (message.method !== 'Fetch.requestPaused') return;
    failures.push(
      page.send('Fetch.failRequest', {
        requestId: message.params.requestId,
        errorReason: 'InternetDisconnected',
      })
    );
  };
  page.ws.addEventListener('message', pause);
  await page.send('Fetch.enable', {
    patterns: [{ urlPattern: '*/api/workspaces/public-fixture/*' }],
  });
  await page.load('Page.navigate', { url });
  await waitFor('the public reader network error', async () => {
    if (!failures.length) return null;
    if (await bootOverlayPending(page)) return null;
    const img = decodePng(await page.shot());
    return matching(img, [410, 285, 880, 515], isDark).length > 400;
  });
  await Promise.all(failures);
  assert.deepEqual(fixture.requests, []);
  assert.equal(await page.evaluate('navigator.onLine'), false);
  page.ws.removeEventListener('message', pause);
  await page.send('Fetch.disable');
  const now = await page.evaluate('window.readerClockMs = Date.now() + 60_000');
  await page.send('Network.overrideNetworkState', {
    ...network,
    offline: false,
  });
  const frame = await waitFor(
    'the same public page and image after rejoining the network',
    async () => {
      if (await bootOverlayPending(page)) return null;
      const png = await page.shot();
      return matching(
        decodePng(png),
        [350, 200, 850, 450],
        (r, g, b) => r < 60 && g > 70 && g < 125 && b > 175
      ).length > 5000
        ? png
        : null;
    }
  );
  assert.equal(await page.evaluate('location.href'), url);
  assert.equal(await page.evaluate('navigator.onLine'), true);
  assert.deepEqual(await page.evaluate('window.publicRequestTimes'), [
    now,
    null,
    now + 2,
  ]);
  assert.deepEqual(
    fixture.requests.map(request => request.method),
    ['GET', 'GET', 'GET']
  );
  assert.deepEqual(page.errors, []);
  assert.deepEqual(page.cspIssues, []);
  save('public-reconnected.png', frame);
  console.log(
    'Desktop public reconnect passed: transport recovered and sampled the advanced browser clock for document and blob'
  );
}

/** Every path that the test server answered. */
const requested = new Set();
const searchFiles = () =>
  [...requested].filter(path => /\/search-(client|worker)\./.test(path));

/**
 * The reads of the showcase store that the tabs report. Each read names its tab
 * (`window.__AFFINE_TEST_TAB__`) and whether the store was empty. With `barrier`, the answer
 * to an empty read of tab `a` or `b` waits until both tabs read an empty store; a second read
 * of one tab does not release it. Every other read gets its answer at once.
 *
 * @param {boolean} barrier
 */
export function createStoreReads(barrier) {
  /** @type {Array<{ tab: string, empty: boolean }>} */
  const log = [];
  /** @type {Array<() => void>} */
  const held = [];
  return {
    log,
    /**
     * @param {string} tab
     * @param {boolean} empty
     * @param {() => void} answer
     */
    arrive(tab, empty, answer) {
      log.push({ tab, empty });
      if (!barrier || !empty || (tab !== 'a' && tab !== 'b')) {
        answer();
        return;
      }
      held.push(answer);
      const arrived = new Set(log.filter(read => read.empty).map(r => r.tab));
      if (arrived.has('a') && arrived.has('b')) {
        for (const release of held.splice(0)) release();
      }
    },
    releaseAll() {
      for (const release of held.splice(0)) release();
    },
  };
}

/**
 * Request handler that serves the desktop page, its modules, the fonts, and the package
 * `pkgDir`. With `reads`, `desktop/start.js` reports to `/read-store?tab=&empty=` whether
 * the showcase store it read was empty, and waits for the answer (`createStoreReads`).
 *
 * @param {string} pkgDir
 * @param {ReturnType<typeof loadStaticAssets>} assets
 * @param {ReturnType<typeof createStoreReads>} [reads]
 */
function serveDesktop(pkgDir, assets, reads) {
  return (req, res) => {
    const reqUrl = new URL(req.url ?? '/', 'http://localhost');
    if (reads && reqUrl.pathname === '/read-store') {
      reads.arrive(
        reqUrl.searchParams.get('tab') ?? '',
        reqUrl.searchParams.get('empty') === 'true',
        () => res.end()
      );
      return;
    }
    const urlPath = reqUrl.pathname;
    requested.add(urlPath);
    const file = staticFile(pkgDir, urlPath);
    const font = urlPath.startsWith('/assets/fonts/')
      ? assets.fonts.get(decodeURIComponent(basename(urlPath)))
      : undefined;
    const cached = font
      ? { body: font, type: MIME_TYPES['.ttf'] }
      : urlPath.startsWith('/pkg/')
        ? assets.pkg.get(file)
        : undefined;
    if (cached) {
      res.writeHead(200, {
        'Content-Type': cached.type,
        'Cache-Control': 'public, max-age=3600, immutable',
      });
      res.end(cached.body);
      return;
    }
    if (!file || urlPath.startsWith('/pkg/') || !existsSync(file)) {
      res.writeHead(404);
      res.end();
      return;
    }
    res.writeHead(200, {
      'Content-Type': MIME_TYPES[extname(file)] ?? 'application/octet-stream',
      'Cache-Control': 'no-store',
    });
    if (reads && urlPath === '/desktop/start.js') {
      const source = readFileSync(file, 'utf8');
      const read = /const store = await openStoreWithEnv\([^;]*\);/;
      assert.match(source, read, 'start.js opens the store');
      res.end(
        source.replace(
          read,
          opened =>
            opened +
            " await fetch('/read-store?tab=' + (window.__AFFINE_TEST_TAB__ ?? '') + '&empty=' + Boolean(store && !store.docIds('ws-affine-desktop').length));"
        )
      );
      return;
    }
    res.end(readFileSync(file));
  };
}

/**
 * Steps 1 to 4: create, edit, and reload documents of both workspaces at `url`. Returns the
 * initial root of the first workspace and the new page of the second workspace.
 *
 * @param {Awaited<ReturnType<typeof connect>>} page
 * @param {string} url
 * @param {(name: string, png: Buffer) => void} save
 */
async function checkPersistence(page, url, save) {
  {
    await page.load('Page.navigate', { url });
    assert.equal(
      await page.evaluate('location.pathname'),
      new URL(url).pathname
    );
    await settledFrame(page);
    await page.evaluate(
      "localStorage.setItem('affine.desktop.askNewDocMode', 'true')"
    );
    await page.load('Page.reload');
    const first = await settledFrame(page);
    save('first-load.png', first.png);
    const seeded = await waitFor(
      'the seeded workspace in IndexedDB',
      async () => {
        const docs = await readStore(page, MAIN_WORKSPACE);
        return docs.length > 0 && docs;
      }
    );
    const seedId = await routeDoc(page, MAIN_WORKSPACE);
    const initialRoot = await readStoreRows(
      page,
      'local:workspace:' + MAIN_WORKSPACE,
      MAIN_WORKSPACE
    );
    await page.click(CLICKS['desktop.sidebar.new_doc_options']);
    const menuPoint = CLICKS['desktop.sidebar.new_edgeless'];
    const menuBox = [
      menuPoint[0] - 18,
      menuPoint[1] - 8,
      menuPoint[0] + 100,
      menuPoint[1] + 8,
    ];
    await waitFor(
      'the new document menu',
      async () =>
        differentPixelRatio(first.img, decodePng(await page.shot()), menuBox) >
        0.02
    );
    await page.click(menuPoint);
    const boardId = await routeDoc(page, MAIN_WORKSPACE, seedId);
    await waitFor('the new board in IndexedDB', async () =>
      (await readStore(page, MAIN_WORKSPACE)).includes(boardId)
    );
    const boardMode = (await readStore(page, MAIN_WORKSPACE, DOC_PROPERTIES))
      .map(boardId)
      .get('primaryMode');
    assert.equal(
      boardMode,
      'edgeless',
      'the first new document has primaryMode edgeless'
    );
    assert.match(
      (await documentText(page, MAIN_WORKSPACE, boardId)).title,
      /^Untitled Board \d+$/,
      'IndexedDB holds the title of the new board'
    );

    await page.evaluate(
      "localStorage.removeItem('affine.desktop.askNewDocMode')"
    );
    await page.load('Page.reload');
    await settledFrame(page);
    const docId = await createPage(page, MAIN_WORKSPACE, TITLE, BODY);
    assert.ok(
      !seeded.includes(boardId) && !seeded.includes(docId),
      'both documents are new'
    );
    const before = await settledFrame(page);
    save('before-reload.png', before.png);
    const route = await page.evaluate('location.search');

    await page.load('Page.reload');
    const after = await settledFrame(page);
    save('after-reload.png', after.png);
    assert.deepEqual(
      await documentText(page, MAIN_WORKSPACE, docId),
      {
        title: TITLE,
        paragraphs: [BODY],
      },
      'IndexedDB holds the title and paragraph of the open page'
    );
    assert.equal(await page.evaluate('location.search'), route);
    assert.deepEqual(
      new Set(await readStore(page, MAIN_WORKSPACE)),
      new Set([...seeded, DOC_PROPERTIES, boardId, docId]),
      'the workspace contains exactly the two new documents'
    );
    const changed = differentPixelRatio(before.img, after.img);
    const fromSeed = differentPixelRatio(first.img, after.img);
    console.log(
      `Frame difference after reload: ${(changed * 100).toFixed(3)}% to before, ${(fromSeed * 100).toFixed(3)}% to the first load`
    );
    assert.ok(
      changed < 0.005,
      'the reloaded frame matches the frame before the reload'
    );
    assert.equal(
      differentPixelRatio(before.img, after.img, SIDEBAR),
      0,
      'the reloaded sidebar, with its collection and tag counts, matches the sidebar before the reload'
    );
    assert.ok(
      fromSeed > 0.01,
      'the reloaded frame is not the seeded first frame'
    );

    await page.evaluate(`(() => {
      const key = 'affine.desktop.workspaceRegistry';
      const list = JSON.parse(localStorage.getItem(key) || '[]');
      if (!list.some(entry => entry && entry.id === ${JSON.stringify(SCRATCH_WORKSPACE)})) {
        list.push({ id: ${JSON.stringify(SCRATCH_WORKSPACE)}, name: 'Local Research Vault', cloud: false });
        localStorage.setItem(key, JSON.stringify(list));
      }
    })()`);
    await page.load('Page.navigate', {
      url: url + '&workspace=ws-local-scratch',
    });
    await settledFrame(page);
    const scratchId = await createPage(
      page,
      SCRATCH_WORKSPACE,
      SCRATCH_TITLE,
      LAST_WORDS
    );
    await page.load('Page.reload');
    const scratchAfterFlush = await settledFrame(page);
    assert.deepEqual(
      await documentText(page, SCRATCH_WORKSPACE, scratchId),
      {
        title: SCRATCH_TITLE,
        paragraphs: [LAST_WORDS],
      },
      'the pagehide flush keeps the scratch title and paragraph'
    );
    save('scratch-first-reload.png', scratchAfterFlush.png);
    const scratchRoute = await page.evaluate('location.search');
    assert.match(scratchRoute, /[?&]workspace=ws-local-scratch&doc=/);
    await page.load('Page.reload');
    const scratchAfter = await settledFrame(page);
    save('scratch-second-reload.png', scratchAfter.png);
    assert.equal(await page.evaluate('location.search'), scratchRoute);
    const scratchChanged = differentPixelRatio(
      scratchAfterFlush.img,
      scratchAfter.img
    );
    console.log(
      `Second workspace frame difference after reload: ${(scratchChanged * 100).toFixed(3)}%`
    );
    assert.ok(
      scratchChanged < 0.005,
      'the second workspace reloads to the same frame'
    );
    assert.deepEqual(page.errors, []);
    return { scratchId, initialRoot };
  }
}

/**
 * Step 9: Quick Search finds the paragraph that step 4 typed in document `scratchId` and
 * opens its page. The pages before it requested no search file. The first search starts the
 * search worker, and the worker keeps its index in `affine-search-cache`.
 *
 * @param {Awaited<ReturnType<typeof connect>>} page
 * @param {string} url
 * @param {string} scratchId
 * @param {(name: string, png: Buffer) => void} save
 */
async function checkBlockSearch(page, url, scratchId, save) {
  assert.deepEqual(
    searchFiles(),
    [],
    'no page requested a search file before a search'
  );
  await page.load('Page.navigate', {
    url: `${url}&workspace=${SCRATCH_WORKSPACE}&doc=${scratchId}`,
  });
  await settledFrame(page);
  await page.click(CLICKS['desktop.sidebar.new_page']);
  await routeDoc(page, SCRATCH_WORKSPACE, scratchId);
  await settledFrame(page);
  assert.deepEqual(searchFiles(), [], 'a new page requests no search file');

  for (const type of ['rawKeyDown', 'keyUp']) {
    await page.send('Input.dispatchKeyEvent', {
      type,
      key: 'k',
      code: 'KeyK',
      modifiers: 2,
      windowsVirtualKeyCode: 75,
      nativeVirtualKeyCode: 75,
    });
  }
  await waitFor(
    'the Quick Search field',
    async () => (await page.evaluate(IME_STATE))?.value === ''
  );
  await page.send('Input.insertText', { text: 'typed' });
  await waitFor('the search worker and its Wasm module', async () =>
    [
      '/desktop/search-client.js',
      '/desktop/search-worker.js',
      '/desktop/search-worker.wasm',
    ].every(path => requested.has(path))
  );
  const found = await settledFrame(page);
  save('block-search.png', found.png);
  await page.key('Enter', 'Enter', 13);
  await waitFor(
    'the page of the paragraph hit',
    async () =>
      new URLSearchParams(await page.evaluate('location.search')).get('doc') ===
      scratchId
  );
  const opened = await settledFrame(page);
  save('block-search-open.png', opened.png);
  await waitFor('the index snapshot in affine-search-cache', () =>
    page.evaluate(`(async () => {
      const names = await indexedDB.databases();
      if (!names.some(({ name }) => name === 'affine-search-cache')) return false;
      const db = await new Promise((ok, fail) => {
        const open = indexedDB.open('affine-search-cache');
        open.onsuccess = () => ok(open.result);
        open.onerror = () => fail(open.error);
      });
      try {
        const keys = await new Promise((ok, fail) => {
          const req = db.transaction('indexes').objectStore('indexes').getAllKeys();
          req.onsuccess = () => ok(req.result);
          req.onerror = () => fail(req.error);
        });
        return keys.includes('local:workspace:${SCRATCH_WORKSPACE}');
      } finally {
        db.close();
      }
    })()`)
  );
  assert.deepEqual(page.errors, []);
  console.log(
    'Block search passed: no search request before the first search, a paragraph hit opened its page, and the index snapshot is in affine-search-cache'
  );
}

/**
 * Step 6: two tabs open the empty store of a new origin at the same time, then a third tab
 * opens it. Without `locks`, the tabs have no `navigator.locks` and both read the empty store.
 *
 * @param {string} debugPort
 * @param {Awaited<ReturnType<typeof connectBrowserTarget>>} browser
 * @param {string} pkgDir
 * @param {ReturnType<typeof loadStaticAssets>} assets
 * @param {AbortSignal} signal
 * @param {boolean} locks
 * @param {(name: string, png: Buffer) => void} save
 */
async function checkTwoFirstOpens(
  debugPort,
  browser,
  pkgDir,
  assets,
  signal,
  locks,
  save
) {
  const reads = createStoreReads(!locks);
  const server = createServer(serveDesktop(pkgDir, assets, reads));
  const connection = await listen(server, signal, () => reads.releaseAll());
  const tabs = [];
  try {
    const url = `${connection.origin}/desktop/?theme=light`;
    // The tab name goes to the read report and not to the URL, which the third tab copies.
    for (const name of ['a', 'b', 'third']) {
      const tab = await connect(debugPort);
      tabs.push(tab);
      await tab.send('Page.addScriptToEvaluateOnNewDocument', {
        source: `window.__AFFINE_TEST_TAB__ = ${JSON.stringify(name)};`,
      });
      if (!locks) {
        await tab.send('Page.addScriptToEvaluateOnNewDocument', {
          source:
            "Object.defineProperty(Navigator.prototype, 'locks', { get: () => undefined });",
        });
      }
    }
    const [a, b, third] = tabs;
    await Promise.all([a, b].map(tab => tab.load('Page.navigate', { url })));
    await a.send('Page.bringToFront');
    await settledFrame(a);
    await b.send('Page.bringToFront');
    const first = await settledFrame(b);
    const route = await b.evaluate('location.href');
    // A stable frame does not tell that the seed writes committed. The third tab opens only
    // after the store holds the workspace root, which lists the page of the route, and that page.
    const routeDocId = new URL(route).searchParams.get('doc');
    assert.ok(routeDocId, `the route names its page: ${route}`);
    const localDb = 'local:workspace:' + MAIN_WORKSPACE;
    await waitFor('the seeded root and page in IndexedDB', async () => {
      const [root, page] = await Promise.all([
        readStoreRows(b, localDb, MAIN_WORKSPACE),
        readStoreRows(b, localDb, routeDocId),
      ]);
      return (
        page.length > 0 &&
        root.some(bytes => Buffer.from(bytes).includes(routeDocId))
      );
    });
    await third.send('Page.bringToFront');
    await third.load('Page.navigate', { url: route });
    const cold = await settledFrame(third);
    const name = locks ? 'locks' : 'no-locks';
    save(`two-tabs-${name}-first.png`, first.png);
    save(`two-tabs-${name}-third.png`, cold.png);
    const sidebar = differentPixelRatio(first.img, cold.img, SIDEBAR);
    const content = differentPixelRatio(first.img, cold.img, [
      SIDEBAR[2] + 22,
      100,
      WIDTH,
      HEIGHT,
    ]);
    const readsOf = tab =>
      reads.log.filter(read => read.tab === tab).map(read => read.empty);
    console.log(
      `Two first opens (${name}): reads ${JSON.stringify(reads.log)}, sidebar difference ${sidebar}, page difference ${content}`
    );
    // Without the lock both tabs read the empty store. With it, one tab reads the empty
    // store and the other tab reads the seed of the first.
    assert.deepEqual(
      [...readsOf('a'), ...readsOf('b')].sort(),
      locks ? [false, true] : [true, true],
      `${name}: the reads of the first two tabs`
    );
    for (const tab of ['a', 'b']) {
      assert.equal(readsOf(tab).length, 1, `${name}: tab ${tab} reads once`);
    }
    assert.deepEqual(
      readsOf('third'),
      [false],
      `${name}: the third tab reads the seed`
    );
    assert.equal(
      reads.log.filter(read => read.empty).length,
      locks ? 1 : 2,
      `${name}: tabs that read an empty store`
    );
    assert.equal(
      sidebar,
      0,
      `${name}: the third tab shows the sidebar of one seed`
    );
    assert.equal(
      content,
      0,
      `${name}: the third tab shows the page of one seed`
    );
    // Without the lock, both tabs write the seed at the same time. A write
    // that the other tab made first at the same time fails and is written
    // again; any other error fails the check.
    const rewrites = tabs.flatMap(tab =>
      tab.errors.filter(error =>
        error.startsWith('IndexedDB write failed and is written again')
      )
    );
    console.log(
      `Two first opens (${name}): ${rewrites.length} writes written again`
    );
    if (locks) assert.deepEqual(rewrites, [], name);
    for (const tab of tabs) {
      assert.deepEqual(
        tab.errors.filter(error => !rewrites.includes(error)),
        [],
        name
      );
    }
  } finally {
    try {
      await waitForCleanup(
        tabs.map(tab => closePage(browser, tab)),
        'Tab cleanup failed'
      );
    } finally {
      await connection.close();
    }
  }
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  await main();
}

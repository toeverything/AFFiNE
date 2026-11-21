#!/usr/bin/env node
/**
 * Self-contained headless Chromium WebAssembly smoke test (zero npm dependencies).
 *
 * Serves `web/` over localhost, launches headless Chromium via CDP with SwiftShader
 * WebGL2 enabled, and asserts:
 *   1. Zero uncaught JS exceptions / Wasm panics.
 *   2. Non-blank rendered `<canvas>` containing actual dark ink glyph pixels inside
 *      the title and mode-switcher pill regions.
 *   3. Clicking the `"Edgeless"` button on the `<canvas>` triggers an observable
 *      visual state transition to Edgeless mode.
 *
 * `--query <string>` loads the page with a query string (for example a live room,
 * `room=<room>&ws=<ws_url>`), and `--min-title-ink <pixels>` raises the amount of ink
 * the title/body region must show before the page is captured, so a page that arrives
 * over the network is captured after it rendered.
 */

import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import zlib from 'node:zlib';

import { measureSurfaceBaselines } from '../../../blocksuite/crates/oracle/surface-baselines.mjs';
import {
  closeBrowserResources,
  createChromiumHarness,
  openPageTarget,
  SWIFTSHADER_OPTIONS,
} from '../hosts/web/scripts/chromium-harness.mjs';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(SCRIPT_DIR, '..');
const REPO_ROOT = path.resolve(ROOT, '../..');
const WEB_DIR = path.join(REPO_ROOT, 'blocksuite/crates/playground/web');
const ORACLE_DIR = path.join(REPO_ROOT, 'blocksuite/crates/oracle');
// `web/index.html` fetches the tracked `ui-tokens` and Source Serif 4 fonts from `assets/fonts/<file>`.
const FONT_DIRS = [
  path.join(REPO_ROOT, 'packages/ui/tokens/fonts'),
  path.join(REPO_ROOT, 'packages/frontend/component/src/fonts/source-serif-4'),
];
const FONT_FILES = new Map(
  FONT_DIRS.flatMap(dir =>
    fs
      .readdirSync(dir, { recursive: true })
      .filter(rel => rel.endsWith('.ttf'))
      .map(rel => [path.basename(rel), path.join(dir, rel)])
  )
);
const ILLUSTRATIONS_DIR = path.join(
  REPO_ROOT,
  'packages/ui/tokens/illustrations'
);
const ILLUSTRATION_FILES = new Map(
  fs.existsSync(ILLUSTRATIONS_DIR)
    ? fs
        .readdirSync(ILLUSTRATIONS_DIR)
        .filter(rel => rel.endsWith('.png'))
        .map(rel => [rel, path.join(ILLUSTRATIONS_DIR, rel)])
    : []
);

function parseArgs(argv) {
  const args = {
    outPage: path.join(ROOT, 'artifacts', 'wasm-chromium.png'),
    outEdgeless: path.join(ROOT, 'artifacts', 'wasm-chromium-edgeless.png'),
    // Query string appended to the page URL, e.g. `room=<room>&ws=<ws_url>`.
    query: '',
    // Dark ink pixels required in the title/body region before the page is captured.
    minTitleInk: 200,
  };
  for (let i = 2; i < argv.length; i += 1) {
    if (argv[i] === '--out' && argv[i + 1]) {
      args.outPage = path.resolve(argv[++i]);
    } else if (argv[i] === '--out-edgeless' && argv[i + 1]) {
      args.outEdgeless = path.resolve(argv[++i]);
    } else if (argv[i] === '--query' && argv[i + 1]) {
      args.query = argv[++i].replace(/^\?/, '');
    } else if (argv[i] === '--min-title-ink' && argv[i + 1]) {
      args.minTitleInk = Number(argv[++i]);
      if (!Number.isFinite(args.minTitleInk) || args.minTitleInk < 0) {
        throw new Error('--min-title-ink requires a non-negative number');
      }
    }
  }
  return args;
}

function mimeType(filePath) {
  if (filePath.endsWith('.html')) return 'text/html; charset=utf-8';
  if (filePath.endsWith('.js') || filePath.endsWith('.mjs'))
    return 'application/javascript; charset=utf-8';
  if (filePath.endsWith('.wasm')) return 'application/wasm';
  if (filePath.endsWith('.css')) return 'text/css; charset=utf-8';
  if (filePath.endsWith('.png')) return 'image/png';
  return 'application/octet-stream';
}

function createStaticServer(dir) {
  return http.createServer((req, res) => {
    const urlPath = (req.url || '/').split('?')[0];
    const rel = urlPath === '/' ? 'index.html' : urlPath.replace(/^\/+/, '');
    const fontFile = rel.startsWith('assets/fonts/')
      ? FONT_FILES.get(decodeURIComponent(rel.slice('assets/fonts/'.length)))
      : undefined;
    const illustrationFile = rel.startsWith('assets/illustrations/')
      ? ILLUSTRATION_FILES.get(
          decodeURIComponent(rel.slice('assets/illustrations/'.length))
        )
      : undefined;
    const mappedFile = fontFile ?? illustrationFile;
    const abs = mappedFile ?? path.resolve(dir, rel);
    if (
      (!mappedFile && !abs.startsWith(dir)) ||
      !fs.existsSync(abs) ||
      fs.statSync(abs).isDirectory()
    ) {
      res.writeHead(404);
      res.end('Not found');
      return;
    }
    res.writeHead(200, {
      'Content-Type': mimeType(abs),
      'Cache-Control': 'no-store',
    });
    fs.createReadStream(abs).pipe(res);
  });
}

function decodePngRgba(buf) {
  const sig = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  if (!buf.subarray(0, 8).equals(sig)) throw new Error('Invalid PNG signature');
  let offset = 8;
  let width = 0;
  let height = 0;
  let bitDepth = 0;
  let colorType = 0;
  const idatChunks = [];
  while (offset < buf.length) {
    const len = buf.readUInt32BE(offset);
    const type = buf.subarray(offset + 4, offset + 8).toString('ascii');
    const data = buf.subarray(offset + 8, offset + 8 + len);
    offset += 12 + len;
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
    } else if (type === 'IDAT') {
      idatChunks.push(data);
    } else if (type === 'IEND') {
      break;
    }
  }
  if (bitDepth !== 8 || (colorType !== 6 && colorType !== 2)) {
    throw new Error(
      `Unsupported PNG format: bitDepth=${bitDepth}, colorType=${colorType}`
    );
  }
  const bpp = colorType === 6 ? 4 : 3;
  const raw = zlib.inflateSync(Buffer.concat(idatChunks));
  const stride = width * bpp;
  const rgba = new Uint8Array(width * height * 4);
  const prevRow = new Uint8Array(stride);
  const curRow = new Uint8Array(stride);

  function paeth(a, b, c) {
    const p = a + b - c;
    const pa = Math.abs(p - a);
    const pb = Math.abs(p - b);
    const pc = Math.abs(p - c);
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
  }

  for (let y = 0; y < height; y += 1) {
    const filter = raw[y * (stride + 1)];
    const rowStart = y * (stride + 1) + 1;
    for (let i = 0; i < stride; i += 1) {
      const x = raw[rowStart + i];
      const a = i >= bpp ? curRow[i - bpp] : 0;
      const b = prevRow[i];
      const c = i >= bpp ? prevRow[i - bpp] : 0;
      let val = x;
      if (filter === 1) val = (x + a) & 0xff;
      else if (filter === 2) val = (x + b) & 0xff;
      else if (filter === 3) val = (x + ((a + b) >> 1)) & 0xff;
      else if (filter === 4) val = (x + paeth(a, b, c)) & 0xff;
      curRow[i] = val;
    }
    for (let x = 0; x < width; x += 1) {
      const dst = (y * width + x) * 4;
      const src = x * bpp;
      rgba[dst] = curRow[src];
      rgba[dst + 1] = curRow[src + 1];
      rgba[dst + 2] = curRow[src + 2];
      rgba[dst + 3] = bpp === 4 ? curRow[src + 3] : 255;
    }
    prevRow.set(curRow);
  }
  return { width, height, rgba };
}

function countDarkInkPixels(img, x0, y0, x1, y1) {
  let dark = 0;
  const minX = Math.max(0, Math.floor(x0));
  const minY = Math.max(0, Math.floor(y0));
  const maxX = Math.min(img.width, Math.ceil(x1));
  const maxY = Math.min(img.height, Math.ceil(y1));
  for (let y = minY; y < maxY; y += 1) {
    for (let x = minX; x < maxX; x += 1) {
      const idx = (y * img.width + x) * 4;
      const r = img.rgba[idx];
      const g = img.rgba[idx + 1];
      const b = img.rgba[idx + 2];
      if (r < 140 && g < 140 && b < 140) dark += 1;
    }
  }
  return dark;
}

function countDifferentPixels(a, b) {
  if (a.width !== b.width || a.height !== b.height) return Infinity;
  let diff = 0;
  for (let i = 0; i < a.rgba.length; i += 4) {
    if (
      Math.abs(a.rgba[i] - b.rgba[i]) > 4 ||
      Math.abs(a.rgba[i + 1] - b.rgba[i + 1]) > 4 ||
      Math.abs(a.rgba[i + 2] - b.rgba[i + 2]) > 4
    ) {
      diff += 1;
    }
  }
  return diff;
}

function sleep(ms) {
  return new Promise(r => setTimeout(r, ms));
}

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.nextId = 1;
    this.pending = new Map();
    this.listeners = new Map();
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener('open', resolve);
      this.ws.addEventListener('error', reject);
    });
    this.ws.addEventListener('message', event => {
      const msg = JSON.parse(event.data);
      if (msg.id) {
        const entry = this.pending.get(msg.id);
        if (entry) {
          this.pending.delete(msg.id);
          if (msg.error)
            entry.reject(new Error(entry.method + ': ' + msg.error.message));
          else entry.resolve(msg.result);
        }
      } else if (msg.method) {
        const list = this.listeners.get(msg.method) || [];
        for (const fn of list) fn(msg.params);
      }
    });
  }

  on(method, fn) {
    const list = this.listeners.get(method) || [];
    list.push(fn);
    this.listeners.set(method, list);
  }

  async send(method, params = {}) {
    await this.ready;
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { method, resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  close() {
    this.ws.close();
  }
}

// Drive the page the way a person's pointer, keyboard and IME do, and read back the hidden
// textarea the browser's text input works on.
function inputProbe(cdp) {
  async function evaluate(expression) {
    const reply = await cdp.send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (reply.exceptionDetails)
      throw new Error(reply.exceptionDetails.exception?.description);
    return reply.result.value;
  }
  const mirror = () =>
    evaluate(
      "Array.from(document.querySelectorAll('textarea')).map(t=>({value:t.value,offset:t.selectionStart,end:t.selectionEnd}))[0]"
    );
  const mouse = (type, [x, y], buttons, modifiers = 0) =>
    cdp.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: type === 'mouseMoved' ? 'none' : 'left',
      buttons,
      modifiers,
      clickCount: 1,
    });
  const click = async point => {
    await mouse('mousePressed', point, 1);
    await mouse('mouseReleased', point, 0);
    await sleep(100);
    return mirror();
  };
  const waitValue = async value => {
    let state;
    for (let i = 0; i < 40; i++) {
      state = await mirror();
      if (state.value === value) return;
      await sleep(50);
    }
    const screenshot = path.join(ROOT, 'artifacts', 'web-smoke-failure.png');
    fs.mkdirSync(path.dirname(screenshot), { recursive: true });
    const shot = await cdp.send('Page.captureScreenshot', { format: 'png' });
    const png = Buffer.from(shot.data, 'base64');
    fs.writeFileSync(screenshot, png);
    const toolbar = await evaluate(`({ focus: document.activeElement?.tagName,
      readOnly: document.querySelector('textarea')?.readOnly, atLink: document.elementFromPoint(426,216)?.tagName })`);
    toolbar.darkPixels = countDarkInkPixels(
      decodePngRgba(png),
      175,
      185,
      560,
      243
    );
    console.error({ screenshot, mirror: state, toolbar });
    throw new Error(
      `Expected mirrored text ${JSON.stringify(value)}, got ${JSON.stringify(state)}`
    );
  };
  const composition = (type, data) =>
    evaluate(
      `document.querySelector('textarea').dispatchEvent(new CompositionEvent(${JSON.stringify(type)},{bubbles:true,data:${JSON.stringify(data)}}))`
    );
  // `modifiers: 2` is Control, the command modifier outside macOS.
  const key = async (key, code, windowsVirtualKeyCode, modifiers = 0) => {
    for (const type of ['rawKeyDown', 'keyUp']) {
      await cdp.send('Input.dispatchKeyEvent', {
        type,
        key,
        code,
        modifiers,
        windowsVirtualKeyCode,
      });
    }
  };
  return { evaluate, mirror, mouse, click, waitValue, composition, key };
}

// Exercise the browser input handler through the same hidden textarea a platform IME uses.
async function checkComposition(cdp) {
  const { mouse, click, waitValue, composition, key } = inputProbe(cdp);
  const undo = () => key('z', 'KeyZ', 90, 2);
  const first = [314, 215],
    second = [331, 254];
  const start = await click(first),
    end = await click(second);
  if (start.value !== 'Page mode' || !end.value.startsWith('This page')) {
    throw new Error(
      `Unable to select the two showcase blocks: ${JSON.stringify([start, end])}`
    );
  }
  for (const reverse of [false, true]) {
    const a = reverse ? second : first,
      b = reverse ? first : second;
    const original = reverse ? start : end;
    await mouse('mousePressed', a, 1);
    await mouse('mouseMoved', b, 1);
    await mouse('mouseReleased', b, 0);
    await waitValue(original.value);
    await composition('compositionstart', '');
    await composition('compositionupdate', 'ni');
    await sleep(75);
    await composition('compositionend', '');
    await waitValue(original.value);
    // Cancellation must restore the directional document range for the next IME.
    await composition('compositionstart', '');
    await composition('compositionupdate', 'nihao');
    await sleep(75);
    await composition('compositionend', '你好');
    const joined = token =>
      start.value.slice(0, start.offset) + token + end.value.slice(end.offset);
    await waitValue(joined('你好'));
    await undo();
    await waitValue(original.value);
    await cdp.send('Input.insertText', { text: 'Z' });
    await waitValue(joined('Z'));
    await undo();
    await waitValue(original.value);
  }
  console.log(
    'Forward and backward cross-block typing, IME cancellation, commit and undo passed'
  );
}

// The formatting toolbar's link field is the text input while it is open: composition
// and paste go into the field, and the paragraph under the selection stays as it was.
async function checkLinkField(cdp) {
  const { evaluate, mirror, mouse, click, waitValue, composition, key } =
    inputProbe(cdp);
  // A few words on the first line of the second showcase block.
  const from = [331, 254],
    to = [400, 254];
  const settleLayout = () =>
    evaluate(
      'new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))'
    );
  await settleLayout();
  await mouse('mousePressed', from, 1);
  await mouse('mouseMoved', to, 1);
  await mouse('mouseReleased', to, 0);
  await settleLayout();
  await sleep(100);
  const paragraph = await mirror();
  if (!(paragraph.end > paragraph.offset + 3)) {
    throw new Error(
      `Link toolbar drag selected fewer than four characters: ${JSON.stringify(paragraph)}`
    );
  }
  if (!paragraph.value.startsWith('This page')) {
    throw new Error(
      `Unable to select in the second showcase block: ${JSON.stringify(paragraph)}`
    );
  }
  // A selection in one paragraph shows a 462 px toolbar without Create Table.
  // It sits 10 px above the selected line and is 37 px tall.
  // The Link button center is 299 px from the left edge and 18 px from the top.
  const midX = (from[0] + to[0]) / 2;
  const link = [midX - 462 / 2 + 299, 243 - 10 - 37 + 18];
  await mouse('mouseMoved', link, 0);
  await mouse('mousePressed', link, 1);
  await mouse('mouseReleased', link, 0);
  await waitValue('');

  // A composition that is cancelled leaves the field empty; one that commits lands once.
  await composition('compositionstart', '');
  await composition('compositionupdate', 'ni');
  await sleep(75);
  await composition('compositionend', '');
  await waitValue('');
  await composition('compositionstart', '');
  await composition('compositionupdate', 'nihao');
  await sleep(75);
  await composition('compositionend', '你好');
  await waitValue('你好');

  // The paste key keeps its default action, so the browser follows it with a `paste`
  // event, and that event's text goes into the field.
  await evaluate(`window.__pasteKeyPrevented = null;
    window.addEventListener('keydown', e => {
      if (e.key === 'v' && e.ctrlKey) window.__pasteKeyPrevented = e.defaultPrevented;
    })`);
  await key('v', 'KeyV', 86, 2);
  const prevented = await evaluate('window.__pasteKeyPrevented');
  if (prevented !== false) {
    throw new Error(
      `Ctrl+V in the link field must keep its default action, defaultPrevented=${prevented}`
    );
  }
  const ignored = await evaluate(`(() => {
    const data = new DataTransfer();
    data.setData('text/plain', '.affine.pro');
    return document.querySelector('textarea').dispatchEvent(
      new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }));
  })()`);
  if (ignored)
    throw new Error('The paste event was not taken by the link field');
  await waitValue('你好.affine.pro');

  // Escape closes the create popover and clears the selection, so no block takes text
  // input. The next drag reads the paragraph back unchanged.
  await key('Escape', 'Escape', 27);
  await waitValue('');

  // Create a link via the single-field create popover, then reopen Link on the linked text
  // to enter the dual-field edit template.
  await mouse('mousePressed', from, 1);
  await mouse('mouseMoved', to, 1);
  await mouse('mouseReleased', to, 0);
  await settleLayout();
  assert.deepEqual(await mirror(), paragraph);
  await click(link);
  await waitValue('');
  await cdp.send('Input.insertText', { text: 'https://example.org/' });
  await waitValue('https://example.org/');
  await key('Enter', 'Enter', 13);
  await waitValue(paragraph.value);
  await settleLayout();
  await click(link);
  await waitValue('https://example.org/');

  // Dual-field LinkBar: clicking the Text row mirrors the selected paragraph slice, and
  // clicking back to the URL row restores focus to the edited URL.
  const selectedSlice = paragraph.value.slice(paragraph.offset, paragraph.end);
  // With both fields open the toolbar is 100 px tall: the Text row starts 37 px and the
  // URL row 65 px below its top edge, and each row is 28 px tall.
  const textFieldPt = [midX, 243 - 10 - 100 + 37 + 14];
  await mouse('mouseMoved', textFieldPt, 0);
  await mouse('mousePressed', textFieldPt, 1);
  await mouse('mouseReleased', textFieldPt, 0);
  await waitValue(selectedSlice);
  const urlFieldPt = [midX - 40, 243 - 10 - 100 + 65 + 14];
  await mouse('mouseMoved', urlFieldPt, 0);
  await mouse('mousePressed', urlFieldPt, 1);
  await mouse('mouseReleased', urlFieldPt, 0);
  await waitValue('https://example.org/');

  const fields = [
    { point: textFieldPt, value: selectedSlice },
    { point: urlFieldPt, value: 'https://example.org/' },
  ];
  for (const [from, to] of [fields, [...fields].reverse()]) {
    await click(from.point);
    await waitValue(from.value);
    await cdp.send('Input.imeSetComposition', {
      text: 'ni',
      selectionStart: 2,
      selectionEnd: 2,
    });
    await waitValue(from.value + 'ni');
    await click(to.point);
    await waitValue(to.value);
    const { offset, end } = await mirror();
    await cdp.send('Input.insertText', { text: 'Q' });
    to.value = to.value.slice(0, offset) + 'Q' + to.value.slice(end);
    await waitValue(to.value);
    await key('Tab', 'Tab', 9);
    await waitValue(from.value + 'ni');
    await key('Tab', 'Tab', 9, 8);
    await waitValue(to.value);
    await click(from.point);
    await cdp.send('Input.insertText', { text: 'K' });
    from.value += 'niK';
    await waitValue(from.value);
  }

  // The first click position inside Text is before its first glyph.
  await click([midX - 462 / 2 + 10, textFieldPt[1]]);
  await waitValue(fields[0].value);
  await cdp.send('Input.insertText', { text: '!' });
  await waitValue('!' + fields[0].value);

  // Closing the field hands the text input back to the paragraph, untouched.
  await key('Escape', 'Escape', 27);
  await waitValue(paragraph.value);

  async function openWithPreedit() {
    const selected = await mirror();
    if (
      selected.offset !== paragraph.offset ||
      selected.end !== paragraph.end
    ) {
      await mouse('mousePressed', from, 1, 1);
      await mouse('mouseMoved', to, 1, 1);
      await mouse('mouseReleased', to, 0, 1);
    }
    await settleLayout();
    assert.deepEqual(await mirror(), paragraph);
    await click(link);
    await waitValue('https://example.org/');
    await key('Tab', 'Tab', 9);
    await waitValue(selectedSlice);
    await cdp.send('Input.imeSetComposition', {
      text: 'ni',
      selectionStart: 2,
      selectionEnd: 2,
    });
    await waitValue(selectedSlice + 'ni');
  }

  // Clicking outside discards the link edit and places the first new input in the body.
  await openWithPreedit();
  const bodyPoint = [698, 254];
  const caret = paragraph.value.indexOf('BlockFlow') + 'BlockFl'.length;
  await evaluate(`window.__linkBodyInput = null;
    document.querySelector('textarea').addEventListener('input', event => {
      if (event.data === 'K') window.__linkBodyInput = [event.inputType, event.isComposing];
    })`);
  await mouse('mousePressed', bodyPoint, 1);
  await mouse('mouseReleased', bodyPoint, 0);
  await cdp.send('Input.insertText', { text: 'K' });
  await waitValue(
    paragraph.value.slice(0, caret) + 'K' + paragraph.value.slice(caret)
  );
  assert.deepEqual(await evaluate('window.__linkBodyInput'), [
    'insertText',
    false,
  ]);
  await key('z', 'KeyZ', 90, 2);
  await waitValue(paragraph.value);

  // Apply keeps the marked link text, then returns input to the paragraph. Over a link, the
  // URL row also shows the 64 px Remove button after a 4 px gap, so Apply is 68 px further left.
  await openWithPreedit();
  await settleLayout();
  await click([midX + 197.5 - (64 + 4), urlFieldPt[1]]);
  await waitValue(
    paragraph.value.slice(0, paragraph.end) +
      'ni' +
      paragraph.value.slice(paragraph.end)
  );
  await key('z', 'KeyZ', 90, 2);
  await waitValue(paragraph.value);
  await key('z', 'KeyZ', 90, 2);
  await waitValue(paragraph.value);
  console.log('Link field composition, paste, apply, and dismissal passed');
}

// The bundled fonts have no Devanagari or Bengali glyphs, so the browser must draw each unit
// of these words. The check reads the draw calls, because a runner can lack a system font.
async function checkScriptFallback(cdp) {
  const { evaluate, click, waitValue, key } = inputProbe(cdp);
  const units = ['हि', 'न्दी', 'অ্যা', 'প'];
  await evaluate(`{
    const drawn = (window.__drawnText = []);
    const context = OffscreenCanvasRenderingContext2D.prototype;
    const { fillText } = context;
    context.fillText = function (text, ...rest) {
      drawn.push(text);
      return fillText.call(this, text, ...rest);
    };
    window.__restoreFillText = () => { context.fillText = fillText; };
  }`);
  const { value, offset } = await click([331, 254]);
  const text = 'हिन्दी অ্যাপ';
  await cdp.send('Input.insertText', { text });
  await waitValue(value.slice(0, offset) + text + value.slice(offset));
  let drawn = [];
  for (let attempt = 0; attempt < 40; attempt += 1) {
    drawn = await evaluate('window.__drawnText');
    if (units.every(unit => drawn.includes(unit))) break;
    await sleep(50);
  }
  await evaluate('window.__restoreFillText()');
  assert.deepEqual(
    units.filter(unit => !drawn.includes(unit)),
    []
  );
  await key('z', 'KeyZ', 90, 2);
  await waitValue(value);
  console.log('Browser fallback of Devanagari and Bengali text passed');
}

// The browser gives the first `ResizeObserver` entry after the first frame. This check holds that
// entry back: a click must find the same text before and after it, so the first frame already
// lays the page out at the size of the canvas.
async function checkFirstFrameSize(cdp, url, deviceScaleFactor) {
  const { evaluate, mirror, click } = inputProbe(cdp);
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 1281,
    height: 803,
    deviceScaleFactor,
    mobile: false,
  });
  await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
    source: `{
      const held = [];
      window.ResizeObserver = class extends ResizeObserver {
        constructor(callback) {
          super((...args) => window.__sendSizes ? callback(...args) : held.push(() => callback(...args)));
        }
      };
      window.__heldSizes = held;
    }`,
  });
  await cdp.send('Page.navigate', { url });
  const waitFor = async expression => {
    for (let i = 0; i < 80; i += 1) {
      if (await evaluate(expression)) return;
      await sleep(250);
    }
    throw new Error(`Timed out waiting for ${expression}`);
  };
  await waitFor(
    'Boolean(window.__playgroundReady && window.__heldSizes.length)'
  );
  const clickUntil = async (point, done) => {
    let state = await click(point);
    for (let i = 0; i < 40 && !done(state); i += 1) {
      await sleep(50);
      state = await mirror();
    }
    return state;
  };
  const point = [331, 254];
  const before = await clickUntil(point, state => state?.offset > 0);
  assert.ok(before?.offset > 0, JSON.stringify(before));
  await evaluate(
    'window.__sendSizes = true; for (const send of window.__heldSizes) send();'
  );
  await waitFor(
    `document.querySelector('canvas').width === ${Math.round(1281 * deviceScaleFactor)}`
  );
  // The click in another block starts a new click count, so the last click is not a double click
  // at any speed of the machine.
  const other = await clickUntil(
    [314, 215],
    state => !isDeepStrictEqual(state, before)
  );
  assert.notDeepEqual(other, before);
  const after = await clickUntil(point, state =>
    isDeepStrictEqual(state, before)
  );
  assert.deepEqual(after, before);
  console.log(`First frame at ${deviceScaleFactor}x uses the canvas size`);
}

async function main() {
  const args = parseArgs(process.argv);
  const pkgJs = path.join(WEB_DIR, 'pkg', 'playground.js');
  if (!fs.existsSync(pkgJs)) {
    throw new Error(`Missing wasm-bindgen output at ${pkgJs}`);
  }

  let harness;
  let server;
  let cdp;
  const errors = [];
  const consoleLogs = [];
  try {
    harness = createChromiumHarness({ tmpPrefix: 'affine-web-smoke-' });
    server = createStaticServer(WEB_DIR);
    await new Promise((ok, fail) => {
      server.once('error', fail);
      server.listen(0, '127.0.0.1', ok);
    });
    const { port } = server.address();
    const browserPort = await harness.launchChromium(SWIFTSHADER_OPTIONS);
    const attachPage = async target => {
      cdp?.close();
      cdp = new CdpClient(target.webSocketDebuggerUrl);
      await cdp.send('Page.enable');
      await cdp.send('Runtime.enable');
      await cdp.send('Emulation.setDeviceMetricsOverride', {
        width: 1280,
        height: 800,
        deviceScaleFactor: 1,
        mobile: false,
      });

      cdp.on('Runtime.exceptionThrown', params => {
        const desc =
          params?.exceptionDetails?.exception?.description ||
          params?.exceptionDetails?.text ||
          'exception';
        errors.push(`Runtime.exceptionThrown: ${desc}`);
      });
      cdp.on('Runtime.consoleAPICalled', params => {
        const text = (params.args || [])
          .map(a => a.value ?? a.description ?? '')
          .join(' ');
        consoleLogs.push(`[console.${params.type}] ${text}`);
        if (params.type === 'error') {
          errors.push(`console.error: ${text}`);
        }
      });

      await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true });
      await cdp.send('Page.bringToFront');
    };
    await attachPage(await openPageTarget(browserPort));
    const pageUrl = `http://127.0.0.1:${port}/${args.query ? `?${args.query}` : ''}`;
    const navigateToCanvas = async url => {
      await cdp.send('Page.navigate', { url });

      // Wait for wasm init + graphics init + ResizeObserver sizing canvas to 1280x800
      let ready = false;
      let lastState = null;
      for (let i = 0; i < 80; i += 1) {
        const evalRes = await cdp.send('Runtime.evaluate', {
          expression: `JSON.stringify({
          ready: Boolean(window.__playgroundReady),
          err: window.__playgroundError,
          bodyText: (document.body && document.body.innerText || '').trim(),
          inputMounted: Boolean(document.querySelector('textarea')),
          canvasCount: document.querySelectorAll('canvas').length,
          canvasRect: (() => {
            const c = document.querySelector('canvas');
            if (!c) return null;
            const r = c.getBoundingClientRect();
            return { w: r.width, h: r.height, cw: c.width, ch: c.height };
          })()
        })`,
          returnByValue: true,
        });
        const state = JSON.parse(evalRes.result.value);
        lastState = state;
        if (state.err) throw new Error(`Wasm init error: ${state.err}`);
        if (state.bodyText && state.bodyText.length > 0) {
          throw new Error(
            `Browser page reported error text: ${state.bodyText}\nLogs: ${consoleLogs.join('\n')}`
          );
        }
        if (
          state.ready &&
          state.inputMounted &&
          state.canvasCount > 0 &&
          state.canvasRect &&
          state.canvasRect.cw >= 1200 &&
          state.canvasRect.ch >= 700
        ) {
          ready = true;
          break;
        }
        await sleep(250);
      }
      if (!ready) {
        throw new Error(
          `Timed out waiting for Wasm canvas to mount at 1280x800. lastState=${JSON.stringify(lastState)} Errors=${errors.join('; ')} Logs=${consoleLogs.join(' | ')}`
        );
      }

      return lastState;
    };
    const lastState = await navigateToCanvas(pageUrl);

    // Wait for SwiftShader WebGL2 first frame paint (compile + draw can take >1s)
    let png1 = null;
    let img1 = null;
    let pillDark = 0;
    let titleDark = 0;
    for (let attempt = 0; attempt < 40; attempt += 1) {
      await sleep(300);
      const shot1 = await cdp.send('Page.captureScreenshot', { format: 'png' });
      png1 = Buffer.from(shot1.data, 'base64');
      img1 = decodePngRgba(png1);
      pillDark = countDarkInkPixels(img1, 547, 8, 733, 44);
      titleDark = countDarkInkPixels(img1, 168, 100, 900, 260);
      if (pillDark >= 40 && titleDark >= args.minTitleInk) {
        break;
      }
    }
    fs.mkdirSync(path.dirname(args.outPage), { recursive: true });
    fs.writeFileSync(args.outPage, png1);

    // Assert actual dark ink glyph pixels exist in the mode pill and title regions
    console.log(
      `Web Wasm Page render: ${img1.width}x${img1.height}, pillDarkPx=${pillDark}, titleDarkPx=${titleDark}`
    );
    if (pillDark < 40) {
      throw new Error(
        `Expected rendered glyph pixels inside mode-switcher pill (>=40), got ${pillDark}. state=${JSON.stringify(lastState)} logs=${consoleLogs.join(' | ')}`
      );
    }
    if (titleDark < args.minTitleInk) {
      throw new Error(
        `Expected rendered glyph pixels inside title/body region (>=${args.minTitleInk}), got ${titleDark}. state=${JSON.stringify(lastState)} logs=${consoleLogs.join(' | ')}`
      );
    }

    if (!args.query) {
      await checkComposition(cdp);
      await checkLinkField(cdp);
      await checkScriptFallback(cdp);
      const baselines = await measureSurfaceBaselines(inputProbe(cdp).evaluate);
      assert.deepEqual(
        baselines,
        JSON.parse(
          fs.readFileSync(
            path.join(ORACLE_DIR, 'surface-baselines.json'),
            'utf8'
          )
        )
      );
      console.log('Chromium DOM and Canvas surface label baselines passed');
    }

    // Click "Edgeless" segment (pill centered at x=640, w=186 -> pill_x=547; edgeless x=548+94..548+180 -> center=685, y=26)
    const clickX = 685;
    const clickY = 26;
    await cdp.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x: clickX,
      y: clickY,
      button: 'none',
    });
    await cdp.send('Input.dispatchMouseEvent', {
      type: 'mousePressed',
      x: clickX,
      y: clickY,
      button: 'left',
      clickCount: 1,
    });
    await cdp.send('Input.dispatchMouseEvent', {
      type: 'mouseReleased',
      x: clickX,
      y: clickY,
      button: 'left',
      clickCount: 1,
    });
    await sleep(600);

    const shot2 = await cdp.send('Page.captureScreenshot', { format: 'png' });
    const png2 = Buffer.from(shot2.data, 'base64');
    fs.mkdirSync(path.dirname(args.outEdgeless), { recursive: true });
    fs.writeFileSync(args.outEdgeless, png2);
    const img2 = decodePngRgba(png2);

    const diffPx = countDifferentPixels(img1, img2);
    console.log(`Web Wasm Edgeless click diffPixels=${diffPx}`);
    if (diffPx < 5000) {
      throw new Error(
        `Clicking Edgeless did not produce expected visual transition (diffPixels=${diffPx})`
      );
    }
    const edgelessInk = countDarkInkPixels(img2, 40, 80, 1240, 760);
    console.log(`Web Wasm Edgeless canvas ink=${edgelessInk}`);
    if (edgelessInk < 500) {
      throw new Error(
        `Expected non-trivial Edgeless canvas ink (>=500), got ${edgelessInk}`
      );
    }

    if (!args.query) {
      // Exercise Edgeless bottom creation toolbar: select Shape tool (`s`) and drag a new shape on canvas.
      await cdp.send('Input.dispatchMouseEvent', {
        type: 'mousePressed',
        x: 640,
        y: 400,
        button: 'left',
        clickCount: 1,
      });
      await cdp.send('Input.dispatchMouseEvent', {
        type: 'mouseReleased',
        x: 640,
        y: 400,
        button: 'left',
        clickCount: 1,
      });
      await sleep(100);
      for (const type of ['rawKeyDown', 'keyUp']) {
        await cdp.send('Input.dispatchKeyEvent', {
          type,
          key: 's',
          code: 'KeyS',
          windowsVirtualKeyCode: 83,
        });
      }
      await sleep(100);
      await cdp.send('Input.dispatchMouseEvent', {
        type: 'mousePressed',
        x: 520,
        y: 300,
        button: 'left',
        clickCount: 1,
      });
      await cdp.send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: 680,
        y: 400,
        button: 'left',
        buttons: 1,
      });
      await cdp.send('Input.dispatchMouseEvent', {
        type: 'mouseReleased',
        x: 680,
        y: 400,
        button: 'left',
        clickCount: 1,
      });
      await sleep(300);
      const shotShape = await cdp.send('Page.captureScreenshot', {
        format: 'png',
      });
      const imgShape = decodePngRgba(Buffer.from(shotShape.data, 'base64'));
      const shapeDiff = countDifferentPixels(img2, imgShape);
      console.log(`Web Wasm Edgeless shape creation diffPixels=${shapeDiff}`);
      if (shapeDiff < 100) {
        throw new Error(
          `Edgeless shape creation produced insufficient visual change (${shapeDiff})`
        );
      }

      // Also verify direct `?mode=edgeless` cold load without WebGL2/WebGPU shader errors.
      // A fresh target has no renderer or CDP state from the edited page.
      await attachPage(await openPageTarget(browserPort));
      await navigateToCanvas(`http://127.0.0.1:${port}/?mode=edgeless`);
      await inputProbe(cdp).evaluate(`new Promise(resolve => {
        requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)));
      })`);
      const shot3 = await cdp.send('Page.captureScreenshot', { format: 'png' });
      const img3 = decodePngRgba(Buffer.from(shot3.data, 'base64'));
      const edgelessDirectInk = countDarkInkPixels(img3, 40, 80, 1240, 760);
      console.log(`Web Wasm direct ?mode=edgeless ink=${edgelessDirectInk}`);
      if (edgelessDirectInk < 500) {
        throw new Error(
          `Direct ?mode=edgeless rendered insufficient ink (${edgelessDirectInk})`
        );
      }

      for (const scale of [1, 1.25]) {
        await attachPage(await openPageTarget(browserPort));
        await checkFirstFrameSize(cdp, pageUrl, scale);
      }
    }
    if (errors.length > 0) {
      throw new Error(
        `Uncaught browser errors during Wasm smoke test:\n${errors.join('\n')}`
      );
    }

    console.log('Web Wasm Chromium smoke test PASSED.');
  } finally {
    await closeBrowserResources(harness, cdp, server);
  }
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

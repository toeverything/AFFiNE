import assert from 'node:assert/strict';
import { test } from 'node:test';

import { installPlaygroundPreviewBridge } from '../../../../../blocksuite/crates/playground/web/preview-workers.js';

function createFakeDom() {
  const children = [];
  const embedLayer = {
    style: {},
    append(el) {
      children.push(el);
    },
  };
  const revoked = [];
  let blobSeq = 0;

  const originalWindow = globalThis.window;
  const originalDocument = globalThis.document;
  const originalWorker = globalThis.Worker;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;

  const workers = [];
  class FakeWorker {
    constructor(url) {
      this.url = url;
      this.listeners = new Map();
      this.posted = [];
      this.terminated = false;
      workers.push(this);
    }
    terminate() {
      this.terminated = true;
    }
    addEventListener(type, fn) {
      const list = this.listeners.get(type) || [];
      list.push(fn);
      this.listeners.set(type, list);
    }
    postMessage(msg) {
      this.posted.push(msg);
    }
    emit(type, event) {
      return Promise.all((this.listeners.get(type) || []).map(fn => fn(event)));
    }
  }

  const windowListeners = new Map();
  globalThis.window = {
    location: { href: 'https://app.affine.test/playground/' },
    addEventListener(type, fn) {
      const list = windowListeners.get(type) || [];
      list.push(fn);
      windowListeners.set(type, list);
    },
    removeEventListener(type, fn) {
      const list = windowListeners.get(type) || [];
      windowListeners.set(
        type,
        list.filter(item => item !== fn)
      );
    },
    emit(type, event) {
      for (const fn of windowListeners.get(type) || []) {
        fn(event);
      }
    },
    listenerCount(type) {
      return (windowListeners.get(type) || []).length;
    },
  };
  globalThis.document = {
    body: embedLayer,
    hasFocus: () => true,
    getElementById(id) {
      return id === 'embed-layer' ? embedLayer : null;
    },
    createElement(tag) {
      const attrs = new Map();
      const listeners = new Map();
      const el = {
        tagName: tag.toUpperCase(),
        dataset: {},
        style: {},
        src: '',
        setAttribute(k, v) {
          attrs.set(k, String(v));
        },
        getAttribute(k) {
          return attrs.get(k) ?? null;
        },
        addEventListener(type, fn) {
          const list = listeners.get(type) || [];
          list.push(fn);
          listeners.set(type, list);
        },
        emit(type, event) {
          for (const fn of listeners.get(type) || []) {
            fn(event);
          }
        },
        getBoundingClientRect() {
          const left = parseFloat(el.style.left) || 0;
          const top = parseFloat(el.style.top) || 0;
          const width = parseFloat(el.style.width) || 0;
          const height = parseFloat(el.style.height) || 0;
          return {
            left,
            top,
            width,
            height,
            right: left + width,
            bottom: top + height,
          };
        },
        remove() {
          const idx = children.indexOf(el);
          if (idx >= 0) children.splice(idx, 1);
        },
        click() {},
      };
      return el;
    },
  };
  globalThis.Worker = FakeWorker;
  URL.createObjectURL = () => `blob:test-${++blobSeq}`;
  URL.revokeObjectURL = url => {
    revoked.push(url);
  };

  return {
    children,
    embedLayer,
    revoked,
    workers,
    restore() {
      globalThis.window = originalWindow;
      globalThis.document = originalDocument;
      globalThis.Worker = originalWorker;
      URL.createObjectURL = originalCreateObjectURL;
      URL.revokeObjectURL = originalRevokeObjectURL;
    },
  };
}

void test('reconcileHtmlEmbeds mounts, updates html blob URLs, and unmounts stale iframes without allow-same-origin', () => {
  const env = createFakeDom();
  try {
    installPlaygroundPreviewBridge({});
    const bridge = globalThis.window.__playgroundPreview;

    bridge.reconcileHtmlEmbeds(
      JSON.stringify([
        {
          id: 'ext-1',
          html: '<p>v1</p>',
          x: 20,
          y: 100,
          w: 300,
          h: 120,
          visible: true,
        },
      ])
    );
    assert.equal(env.children.length, 1);
    const iframe = env.children[0];
    assert.equal(iframe.getAttribute('sandbox'), 'allow-scripts');
    assert.equal(
      iframe.getAttribute('sandbox').includes('allow-same-origin'),
      false
    );
    const firstUrl = iframe.src;
    assert.equal(iframe.style.top, '100px');

    // Scroll + HTML content update revokes old blob URL and refreshes src + position.
    bridge.reconcileHtmlEmbeds([
      {
        id: 'ext-1',
        html: '<p>v2</p>',
        x: 20,
        y: 64,
        w: 300,
        h: 120,
        visible: true,
      },
    ]);
    assert.equal(env.children.length, 1);
    assert.notEqual(iframe.src, firstUrl);
    assert.ok(
      env.revoked.includes(firstUrl),
      'old blob URL must be revoked on HTML change'
    );
    assert.equal(iframe.style.top, '64px');

    // Re-installing the bridge cleans up previous global listeners (zero listener leak).
    assert.equal(globalThis.window.listenerCount('pointerdown'), 1);
    assert.equal(globalThis.window.listenerCount('wheel'), 1);
    installPlaygroundPreviewBridge({});
    assert.equal(globalThis.window.listenerCount('pointerdown'), 1);
    assert.equal(globalThis.window.listenerCount('wheel'), 1);
    const activeBridge = globalThis.window.__playgroundPreview;
    activeBridge.reconcileHtmlEmbeds([
      {
        id: 'ext-1',
        html: '<p>v2</p>',
        x: 20,
        y: 64,
        w: 300,
        h: 120,
        visible: true,
      },
    ]);
    const liveIframe = env.children[0];
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Click inside iframe activates pointerEvents; wheel or pointerleave deactivates for smooth scrolling.
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    globalThis.window.emit('wheel', {});
    assert.equal(liveIframe.style.pointerEvents, 'none');
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    liveIframe.emit('pointerleave', {});
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Cross-origin blob iframe wheel postMessage deactivates iframe capture immediately.
    liveIframe.contentWindow = {};
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 100 });
    assert.equal(liveIframe.style.pointerEvents, 'auto');
    globalThis.window.emit('message', {
      source: liveIframe.contentWindow,
      data: {
        type: '__affine_embed_wheel',
        dx: 0,
        dy: 120,
        dm: 0,
        cx: 10,
        cy: 10,
      },
    });
    assert.equal(liveIframe.style.pointerEvents, 'none');

    // Switching mode / deleting block reconciles to [] and unmounts + revokes blob URL.
    const secondUrl = liveIframe.src;
    activeBridge.reconcileHtmlEmbeds([]);
    assert.equal(env.children.length, 0);
    assert.ok(
      env.revoked.includes(secondUrl),
      'blob URL must be revoked on unmount'
    );
  } finally {
    env.restore();
  }
});

void test('a hidden split pane releases its iframe and leaves the other pane visible and interactive', () => {
  const env = createFakeDom();
  try {
    const bridge = installPlaygroundPreviewBridge({});
    const left = { id: 'p1-html', x: 10, y: 10, w: 100, h: 100, visible: true };
    const right = { ...left, id: 'p2-html', x: 210 };
    bridge.reconcileHtmlEmbeds([left, right]);
    const [leftFrame, rightFrame] = env.children;
    assert.equal(leftFrame.style.display, 'block');
    assert.equal(rightFrame.style.display, 'block');
    assert.notEqual(env.embedLayer.style.visibility, 'hidden');

    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 50 });
    assert.equal(leftFrame.style.pointerEvents, 'auto');
    bridge.reconcileHtmlEmbeds([{ ...left, visible: false }, right]);
    assert.equal(leftFrame.style.display, 'none');
    assert.equal(leftFrame.style.pointerEvents, 'none');
    assert.equal(rightFrame.style.display, 'block');
    assert.notEqual(env.embedLayer.style.visibility, 'hidden');

    globalThis.window.emit('pointerdown', { clientX: 250, clientY: 50 });
    assert.equal(rightFrame.style.pointerEvents, 'auto');
    bridge.reconcileHtmlEmbeds([right]);
    assert.deepEqual(env.children, [rightFrame]);
    assert.equal(rightFrame.style.display, 'block');
    assert.equal(rightFrame.style.pointerEvents, 'auto');
    assert.notEqual(env.embedLayer.style.visibility, 'hidden');
  } finally {
    env.restore();
  }
});

for (const kind of ['mermaid', 'typst']) {
  for (const cancellation of ['dispose', 'worker error']) {
    void test(`${kind} settles once when ${cancellation} interrupts SVG decode`, async () => {
      const env = createFakeDom();
      const originalImage = globalThis.Image;
      let img;
      globalThis.Image = class {
        constructor() {
          img = this;
        }
      };
      try {
        const events = [];
        const bridge = installPlaygroundPreviewBridge({
          deliver_code_preview: () => events.push('success'),
          deliver_code_preview_error: (...args) => events.push(args),
        });
        bridge.requestCodePreview(kind, 'source', false, 1);
        const [worker] = env.workers;
        const [{ id }] = worker.posted;
        const completion = worker.emit('message', {
          data: {
            id,
            ok: true,
            result: { svg: '<svg width="2" height="2"/>' },
          },
        });
        assert.deepEqual(events, []);
        const svgUrl = img.src;
        if (cancellation === 'dispose') {
          bridge.dispose();
        } else {
          await worker.emit('error', {});
        }
        const reason =
          cancellation === 'dispose'
            ? 'preview bridge disposed'
            : `${kind} worker error`;
        const expected = [[kind, 'source', false, 1, reason]];
        assert.deepEqual(events, expected);
        img.onload();
        await completion;
        assert.deepEqual(events, expected);
        assert.deepEqual(env.revoked, [worker.url, svgUrl]);
      } finally {
        globalThis.Image = originalImage;
        env.restore();
      }
    });
  }
}

void test('SVG decode failure revokes its Blob URL and settles the preview once', async () => {
  const env = createFakeDom();
  const originalImage = globalThis.Image;
  let img;
  globalThis.Image = class {
    constructor() {
      img = this;
    }
  };
  try {
    const errors = [];
    const bridge = installPlaygroundPreviewBridge({
      deliver_code_preview_error: (...args) => errors.push(args),
    });
    bridge.requestCodePreview('mermaid', 'source', false, 1);
    const [worker] = env.workers;
    const [{ id }] = worker.posted;
    const completion = worker.emit('message', {
      data: { id, ok: true, result: { svg: '<svg width="2" height="2"/>' } },
    });
    img.onerror(new Error('decode failed'));
    await completion;
    bridge.dispose();
    assert.deepEqual(errors, [
      ['mermaid', 'source', false, 1, 'Error: decode failed'],
    ]);
    assert.deepEqual(env.revoked, [img.src, worker.url]);
  } finally {
    globalThis.Image = originalImage;
    env.restore();
  }
});

void test('worker construction failure revokes its Blob URL and settles the preview once', () => {
  const env = createFakeDom();
  let failedUrl;
  globalThis.Worker = class {
    constructor(url) {
      failedUrl = url;
      throw new Error('worker blocked');
    }
  };
  try {
    const errors = [];
    const bridge = installPlaygroundPreviewBridge({
      deliver_code_preview_error: (...args) => errors.push(args),
    });
    bridge.requestCodePreview('typst', 'source', true, 2);
    bridge.dispose();
    assert.deepEqual(errors, [
      ['typst', 'source', true, 2, 'Error: worker blocked'],
    ]);
    assert.deepEqual(env.revoked, [failedUrl]);
  } finally {
    env.restore();
  }
});

void test('mermaid and typst worker errors fail pending requests instead of stalling in Pending', () => {
  const env = createFakeDom();
  try {
    const errors = [];
    installPlaygroundPreviewBridge({
      deliver_code_preview_error(kind, source, dark, dpr, msg) {
        errors.push({ kind, source, dark, dpr, msg });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;

    bridge.requestCodePreview('mermaid', 'graph TD; A-->B', false, 2);
    assert.equal(env.workers.length, 1);
    env.workers[0].emit('error', new Error('worker crashed'));
    assert.equal(
      env.workers[0].terminated,
      true,
      'crashed mermaid worker must be terminated'
    );
    assert.equal(errors.length, 1);
    assert.equal(errors[0].kind, 'mermaid');

    // Subsequent request after crash must spawn a fresh worker instance (self-healing).
    bridge.requestCodePreview('mermaid', 'graph LR; X-->Y', false, 2);
    assert.equal(
      env.workers.length,
      2,
      'must spawn a fresh mermaid worker after error'
    );
    assert.equal(env.workers[1].terminated, false);
    assert.equal(env.workers[1].posted.length, 1);

    bridge.registerFont(new Uint8Array([0, 1, 0, 0]));
    bridge.requestCodePreview('typst', '= Hello', true, 2);
    assert.equal(env.workers.length, 3);
    assert.equal(
      env.workers[2].posted[0].op,
      'register_font',
      'typst worker must receive registered web fonts before its first compile'
    );
    assert.ok(
      env.workers[2].posted[1].source.includes(
        '#show math.equation: set text(font: "New Computer Modern Math")'
      ) && env.workers[2].posted[1].source.endsWith('= Hello')
    );
    env.workers[2].emit('messageerror', {});
    assert.equal(
      env.workers[2].terminated,
      true,
      'crashed typst worker must be terminated'
    );
    assert.equal(errors.length, 2);
    assert.equal(errors[1].kind, 'typst');

    bridge.requestCodePreview('typst', '= Retry', true, 2);
    assert.equal(
      env.workers.length,
      4,
      'must spawn a fresh typst worker after messageerror'
    );
    assert.equal(env.workers[3].posted.length, 2);
    assert.equal(env.workers[3].posted[0].op, 'register_font');
    assert.ok(env.workers[3].posted[1].source.endsWith('= Retry'));
  } finally {
    env.restore();
  }
});

void test('pickImages and pickAttachments bind requestId, finish on change/cancel, reject oversized files before arrayBuffer, and keep deliverPdfAttachment independent', async () => {
  const env = createFakeDom();
  const createdInputs = [];
  globalThis.document.body = {
    append(el) {
      createdInputs.push(el);
    },
  };
  try {
    const events = [];
    installPlaygroundPreviewBridge({
      deliver_picked_image_for(reqId, bytes) {
        events.push({ op: 'img', reqId, len: bytes.byteLength });
      },
      deliver_picked_attachment_for(reqId, bytes, name, mime) {
        events.push({ op: 'att', reqId, len: bytes.byteLength, name, mime });
      },
      report_oversized_picked_media(reqId, isAttachment) {
        events.push({ op: 'oversize', reqId, isAttachment });
      },
      finish_picked_media(reqId) {
        events.push({ op: 'finish', reqId });
      },
      deliver_picked_pdf(bytes, name) {
        events.push({ op: 'pdf', len: bytes.byteLength, name });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;

    // 1. Interleaved pickImages(101) and pickImages(102): change on 101 finishes 101 in `finally`,
    //    oversized file skips `arrayBuffer()`, and cancel on 102 finishes 102 independently.
    bridge.pickImages(101);
    bridge.pickImages(102);
    assert.equal(createdInputs.length, 2);
    let oversizedRead = false;
    createdInputs[0].files = [
      {
        size: 33 * 1024 * 1024,
        async arrayBuffer() {
          oversizedRead = true;
          return new ArrayBuffer(8);
        },
      },
      {
        type: 'text/plain',
        size: 4,
        async arrayBuffer() {
          assert.fail('a typed non-image must be skipped');
        },
      },
      {
        type: '',
        size: 10,
        async arrayBuffer() {
          throw new Error('file is unreadable');
        },
      },
      {
        type: '',
        size: 8,
        async arrayBuffer() {
          return new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10]).buffer;
        },
      },
    ];
    createdInputs[0].emit('change', {});
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(
      oversizedRead,
      false,
      'oversized file must not allocate arrayBuffer'
    );
    createdInputs[1].emit('cancel', {});

    // 2. pickAttachments(201) delivers in order and calls finish_picked_media(201),
    //    after which deliverPdfAttachment still works on Page B without stale target state.
    bridge.pickAttachments(201);
    createdInputs[2].files = [
      {
        name: 'a.txt',
        type: 'text/plain',
        size: 3,
        async arrayBuffer() {
          return new Uint8Array([65, 66, 67]).buffer;
        },
      },
      {
        name: 'b.txt',
        type: 'text/plain',
        size: 2,
        async arrayBuffer() {
          return new Uint8Array([68, 69]).buffer;
        },
      },
    ];
    createdInputs[2].emit('change', {});
    await new Promise(resolve => setTimeout(resolve, 0));
    bridge.deliverPdfAttachment(
      new Uint8Array([37, 80, 68, 70, 45]),
      'report.pdf'
    );

    assert.deepEqual(events, [
      { op: 'oversize', reqId: 101, isAttachment: false },
      { op: 'img', reqId: 101, len: 8 },
      { op: 'finish', reqId: 101 },
      { op: 'finish', reqId: 102 },
      { op: 'att', reqId: 201, len: 3, name: 'a.txt', mime: 'text/plain' },
      { op: 'att', reqId: 201, len: 2, name: 'b.txt', mime: 'text/plain' },
      { op: 'finish', reqId: 201 },
      { op: 'pdf', len: 5, name: 'report.pdf' },
    ]);
  } finally {
    env.restore();
  }
});

void test('mermaid SVG with width="100%" + viewBox rasterizes at intrinsic viewBox/max-width size instead of 300x150 browser fallback', async () => {
  const env = createFakeDom();
  const originalBlob = globalThis.Blob;
  const originalImage = globalThis.Image;
  const createdBlobs = [];
  const createdCanvases = [];
  globalThis.Blob = class FakeBlob {
    constructor(parts, opts) {
      this.text = parts.join('');
      this.type = opts?.type || '';
      createdBlobs.push(this);
    }
  };
  globalThis.Image = class FakeImage {
    constructor() {
      // Simulate Chromium's 300x150 default when `<svg width="100%">` lacks explicit px dimensions.
      this.naturalWidth = 300;
      this.naturalHeight = 150;
      this.onload = null;
      this.onerror = null;
    }
    set src(_url) {
      const latestSvg = createdBlobs.at(-1)?.text || '';
      const wMatch = /\bwidth="([0-9.]+)"/.exec(latestSvg);
      const hMatch = /\bheight="([0-9.]+)"/.exec(latestSvg);
      if (wMatch && hMatch) {
        this.naturalWidth = Number(wMatch[1]);
        this.naturalHeight = Number(hMatch[1]);
      }
      queueMicrotask(() => this.onload?.());
    }
  };
  const origCreateElement = globalThis.document.createElement;
  globalThis.document.createElement = tag => {
    if (tag === 'canvas') {
      const canvas = {
        width: 0,
        height: 0,
        scales: [],
        draws: [],
        getContext() {
          return {
            scale(sx, sy) {
              canvas.scales.push([sx, sy]);
            },
            drawImage(_img, x, y, w, h) {
              canvas.draws.push([x, y, w, h]);
            },
            getImageData(_x, _y, w, h) {
              return { data: new Uint8ClampedArray(w * h * 4) };
            },
          };
        },
      };
      createdCanvases.push(canvas);
      return canvas;
    }
    return origCreateElement(tag);
  };
  try {
    const delivered = [];
    installPlaygroundPreviewBridge({
      deliver_code_preview(kind, source, dark, dpr, wPt, hPt, wPx, hPx, rgba) {
        delivered.push({
          kind,
          source,
          dark,
          dpr,
          wPt,
          hPt,
          wPx,
          hPx,
          bytes: rgba.byteLength,
        });
      },
    });
    const bridge = globalThis.window.__playgroundPreview;
    bridge.requestCodePreview('mermaid', 'flowchart LR; A-->B-->C', false, 2);
    assert.equal(env.workers.length, 1);
    const reqId = env.workers[0].posted[0].id;
    await env.workers[0].emit('message', {
      data: {
        id: reqId,
        ok: true,
        result: {
          svg: '<svg id="mermaid-1" xmlns="http://www.w3.org/2000/svg" width="100%" style="max-width: 840px;" viewBox="0 0 840 310"><g></g></svg>',
        },
      },
    });
    assert.equal(delivered.length, 1);
    assert.equal(delivered[0].wPt, 840);
    assert.equal(delivered[0].hPt, 310);
    assert.equal(delivered[0].wPx, 1680);
    assert.equal(delivered[0].hPx, 620);
    assert.equal(createdCanvases[0].width, 1680);
    assert.equal(createdCanvases[0].height, 620);
    assert.match(createdBlobs.at(-1).text, /^<svg width="840" height="310" /);
  } finally {
    globalThis.Blob = originalBlob;
    globalThis.Image = originalImage;
    env.restore();
  }
});

void test('registerFont syncs fonts to mermaidWorker across restarts', () => {
  const env = createFakeDom();
  try {
    installPlaygroundPreviewBridge({});
    const bridge = globalThis.window.__playgroundPreview;
    const fontA = new Uint8Array([1, 2, 3, 4]);
    const fontB = new Uint8Array([5, 6, 7, 8]);
    bridge.registerFont(fontA);
    assert.equal(env.workers.length, 0);

    bridge.requestCodePreview('mermaid', 'flowchart LR; A-->B', false, 1);
    assert.equal(env.workers.length, 1);
    assert.equal(env.workers[0].posted[0].op, 'register_font');
    assert.deepEqual(
      Array.from(env.workers[0].posted[0].fontBytes),
      [1, 2, 3, 4]
    );
    assert.equal(env.workers[0].posted[1].source, 'flowchart LR; A-->B');

    bridge.registerFont(fontB);
    assert.equal(env.workers[0].posted[2].op, 'register_font');
    assert.deepEqual(
      Array.from(env.workers[0].posted[2].fontBytes),
      [5, 6, 7, 8]
    );

    env.workers[0].emit('error', new Error('crash'));
    bridge.requestCodePreview('mermaid', 'flowchart LR; C-->D', false, 1);
    assert.equal(env.workers.length, 2);
    assert.equal(env.workers[1].posted[0].op, 'register_font');
    assert.equal(env.workers[1].posted[1].op, 'register_font');
    assert.equal(env.workers[1].posted[2].source, 'flowchart LR; C-->D');
  } finally {
    env.restore();
  }
});

function pdfDeliveryRecorder() {
  const events = [];
  return {
    events,
    exports: {
      deliver_pdf_open(docId, count) {
        events.push(['open', docId, count]);
      },
      deliver_pdf_open_error(docId) {
        events.push(['open_error', docId]);
      },
      deliver_pdf_page(docId, pageIndex, pageCount, scale, wPx, hPx, rgba) {
        events.push([
          'page',
          docId,
          pageIndex,
          pageCount,
          scale,
          wPx,
          hPx,
          rgba.byteLength,
        ]);
      },
      deliver_pdf_page_error(docId, pageIndex, scale) {
        events.push(['page_error', docId, pageIndex, scale]);
      },
    },
  };
}

void test('PDF bridge sends each document once by docId and keeps page errors per page', () => {
  const env = createFakeDom();
  try {
    const { events, exports } = pdfDeliveryRecorder();
    installPlaygroundPreviewBridge(exports);
    const bridge = globalThis.window.__playgroundPreview;
    const wasmMemory = new Uint8Array([0, 37, 80, 68, 70, 0]);
    const pdfView = wasmMemory.subarray(1, 5);

    // Open and render go out back to back, without waiting for the open answer.
    assert.equal(bridge.isPdfOpen(7), false);
    bridge.openPdf(7, pdfView);
    assert.equal(bridge.isPdfOpen(7), true);
    bridge.requestPdfPage(7, 0, 1);
    bridge.requestPdfPage(7, 1, 1);
    bridge.openPdf(8, pdfView);
    bridge.closePdf(99);

    assert.equal(env.workers.length, 1);
    const [open7, p0, p1, open8] = env.workers[0].posted;
    assert.equal(
      env.workers[0].posted.length,
      4,
      'closing an unknown docId sends nothing'
    );
    assert.deepEqual(
      [open7.op, open7.docId, [...open7.pdfBytes]],
      ['pdf_open', 7, [37, 80, 68, 70]]
    );
    assert.notEqual(
      open7.pdfBytes.buffer,
      wasmMemory.buffer,
      'never send the main Wasm memory'
    );
    assert.equal(open7.pdfBytes.byteOffset, 0);
    assert.deepEqual(
      [p0.op, p0.docId, p0.pageIndex, p0.scale],
      ['pdf_render', 7, 0, 1]
    );
    assert.equal(
      'pdfBytes' in p0,
      false,
      'a page request carries no PDF bytes'
    );

    const answer = (msg, data) =>
      env.workers[0].emit('message', { data: { id: msg.id, ...data } });
    answer(open7, { ok: true, result: { pageCount: 5 } });
    answer(p0, { ok: false, error: 'page 0 render error' });
    answer(p1, {
      ok: true,
      result: {
        pageCount: 5,
        widthPx: 2,
        heightPx: 2,
        rgba: new Uint8Array(16),
      },
    });
    answer(open8, { ok: false, error: 'Decryption(PasswordProtected)' });

    bridge.closePdf(7);
    const close7 = env.workers[0].posted.at(-1);
    assert.deepEqual([close7.op, close7.docId], ['pdf_close', 7]);
    assert.equal(bridge.isPdfOpen(7), false);
    answer(close7, { ok: true, result: {} });

    assert.deepEqual(events, [
      ['open', 7, 5],
      ['page_error', 7, 0, 1],
      ['page', 7, 1, 5, 1, 2, 2, 16],
      ['open_error', 8],
    ]);
  } finally {
    env.restore();
  }
});

void test('PDF bridge answers every sent request on a crash, ignores a late error of a replaced worker and restarts without stale documents', () => {
  const env = createFakeDom();
  try {
    const { events, exports } = pdfDeliveryRecorder();
    installPlaygroundPreviewBridge(exports);
    const bridge = globalThis.window.__playgroundPreview;
    const pdf = new Uint8Array([37, 80, 68, 70]);

    bridge.openPdf(1, pdf);
    // The same page twice: each request sent gets its own answer.
    bridge.requestPdfPage(1, 0, 1);
    bridge.requestPdfPage(1, 0, 1);
    const workerA = env.workers[0];
    // A message that cannot be sent leaves no pending request behind.
    const postMessage = workerA.postMessage;
    workerA.postMessage = () => {
      throw new Error('DataCloneError');
    };
    assert.throws(() => bridge.requestPdfPage(1, 9, 1), /DataCloneError/);
    workerA.postMessage = postMessage;
    workerA.emit('error', { message: 'boom' });
    assert.equal(workerA.terminated, true);
    assert.equal(
      bridge.isPdfOpen(1),
      false,
      'a crash forgets the open documents'
    );
    assert.deepEqual(events.splice(0), [
      ['open_error', 1],
      ['page_error', 1, 0, 1],
      ['page_error', 1, 0, 1],
    ]);

    bridge.openPdf(2, pdf);
    bridge.requestPdfPage(2, 0, 1);
    const workerB = env.workers[1];
    // Worker A answers late: an error event, a message error, and a message with B's id.
    workerA.emit('messageerror', {});
    workerA.emit('error', { message: 'late' });
    workerA.emit('message', {
      data: { id: workerB.posted[0].id, ok: true, result: { pageCount: 9 } },
    });
    assert.equal(workerB.terminated, false);
    assert.equal(bridge.isPdfOpen(2), true);
    assert.deepEqual(events, []);

    workerB.emit('message', {
      data: { id: workerB.posted[0].id, ok: true, result: { pageCount: 3 } },
    });
    assert.deepEqual(events.splice(0), [['open', 2, 3]]);

    // A restart drops the pending page request without an answer.
    bridge.restartPdfWorker();
    assert.equal(workerB.terminated, true);
    assert.equal(bridge.isPdfOpen(2), false);
    workerB.emit('message', {
      data: {
        id: workerB.posted[1].id,
        ok: true,
        result: { rgba: new Uint8Array(4) },
      },
    });
    assert.deepEqual(events, []);

    // Disposing the bridge fails what is on its way and terminates the worker.
    bridge.openPdf(3, pdf);
    const workerC = env.workers[2];
    globalThis.window.__playgroundPreviewDispose();
    assert.equal(workerC.terminated, true);
    assert.deepEqual(events, [['open_error', 3]]);
  } finally {
    env.restore();
  }
});

void test('dispose terminates math, mermaid, typst, and pdf workers, fails pending requests, and lazily respawns on reuse', () => {
  const env = createFakeDom();
  try {
    const errors = [];
    const bridge = installPlaygroundPreviewBridge({
      deliver_math_error(latex) {
        errors.push(['math', latex]);
      },
      deliver_code_preview_error(kind, source) {
        errors.push([kind, source]);
      },
      deliver_pdf_open_error(docId) {
        errors.push(['pdf', docId]);
      },
    });
    bridge.registerFont(new Uint8Array([1, 2, 3, 4]));
    bridge.requestMath('x^2', false, 16, '#000', 2);
    bridge.requestCodePreview('mermaid', 'graph TD; A-->B', false, 2);
    bridge.requestCodePreview('typst', '= Hello', true, 2);
    bridge.openPdf(11, new Uint8Array([37, 80, 68, 70]));

    assert.equal(env.workers.length, 4);
    assert.equal(
      env.workers.every(w => !w.terminated),
      true
    );

    bridge.dispose();
    assert.equal(
      env.workers.every(w => w.terminated),
      true,
      'dispose() must terminate every active preview worker'
    );
    assert.deepEqual(errors, [
      ['math', 'x^2'],
      ['mermaid', 'graph TD; A-->B'],
      ['typst', '= Hello'],
      ['pdf', 11],
    ]);
    assert.equal(bridge.isPdfOpen(11), false);

    // Calling dispose() again is a safe no-op.
    bridge.dispose();
    assert.equal(env.workers.length, 4);

    // Subsequent preview requests lazily respawn fresh workers and re-sync registered fonts.
    bridge.requestMath('y^2', false, 16, '#000', 2);
    bridge.requestCodePreview('mermaid', 'graph LR; C-->D', false, 2);
    bridge.requestCodePreview('typst', '= Next', true, 2);
    bridge.openPdf(12, new Uint8Array([37, 80, 68, 70]));
    assert.equal(env.workers.length, 8);
    assert.equal(
      env.workers.slice(4).every(w => !w.terminated),
      true
    );
    assert.equal(env.workers[5].posted[0].op, 'register_font');
    assert.equal(env.workers[6].posted[0].op, 'register_font');
  } finally {
    env.restore();
  }
});

void test('external drag shield restores an interactive frame and blur clears it', async () => {
  const env = createFakeDom();
  try {
    const bridge = installPlaygroundPreviewBridge({});
    bridge.mountHtmlEmbed('file-drop', '<p>Preview</p>', {
      x: 20,
      y: 20,
      w: 100,
      h: 100,
    });
    const iframe = env.children[0];
    globalThis.window.emit('pointerdown', { clientX: 50, clientY: 50 });
    assert.equal(iframe.style.pointerEvents, 'auto');
    bridge.setExternalDragShield(true);
    bridge.setExternalDragShield(true);
    assert.equal(iframe.style.pointerEvents, 'none');
    assert.equal(env.children.length, 2);
    assert.equal(env.children[1].dataset.externalDragShield, '');
    assert.equal(env.children[1].getAttribute('aria-hidden'), 'true');
    iframe.emit('pointerleave', {});
    bridge.setExternalDragShield(false);
    bridge.setExternalDragShield(false);
    assert.equal(env.children.length, 1);
    assert.equal(iframe.style.pointerEvents, 'auto');
    globalThis.document.activeElement = iframe;
    globalThis.window.emit('blur', {});
    await Promise.resolve();
    assert.equal(iframe.style.pointerEvents, 'auto');
    globalThis.document.activeElement = null;
    globalThis.window.emit('blur', {});
    await Promise.resolve();
    assert.equal(iframe.style.pointerEvents, 'none');
    bridge.setExternalDragShield(true);
    assert.equal(globalThis.window.listenerCount('blur'), 1);
    bridge.dispose();
    assert.equal(globalThis.window.listenerCount('blur'), 0);
    assert.equal(env.children.length, 0);
  } finally {
    env.restore();
  }
});

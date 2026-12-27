// @ts-check

import {
  bindWorkerAbi,
  buildStubImports,
  invokeScalarRpc,
} from '../wasm-scalar-rpc.js';

const OPCODE_REGISTER_FONT = 1;
const OPCODE_MERMAID_SVG = 2;
const OPCODE_MATH_SVG = 3;
const OPCODE_TYPST_SVG = 4;
const OPCODE_PDF_OPEN = 5;
const OPCODE_PDF_RENDER = 6;
const OPCODE_PDF_CLOSE = 7;
const OPCODE_MATH_RGBA = 8;

const PDF_PAGE_HEADER_BYTES = 13;
const MATH_RGBA_HEADER_BYTES = 21;

const KINDS = new Set(['mermaid', 'math', 'typst', 'pdf']);

/**
 * Instantiates the pinned `.wasm` binary and binds its linear-memory ABI.
 *
 * @param {string} wasmUrl
 */
async function loadWorkerAbi(wasmUrl) {
  const response = await globalThis.fetch(wasmUrl);
  if (!response.ok) {
    throw new Error(
      `Failed to fetch worker wasm (${response.status}): ${wasmUrl}`
    );
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  const mod = await WebAssembly.compile(bytes);
  const instance = await WebAssembly.instantiate(mod, buildStubImports(mod));
  return bindWorkerAbi(
    /** @type {Record<string, unknown>} */ (
      /** @type {unknown} */ (instance.exports)
    ),
    'Worker'
  );
}

/**
 * @param {...number} words
 * @returns {Uint8Array}
 */
function u32Words(...words) {
  const buf = new Uint8Array(words.length * 4);
  const view = new DataView(buf.buffer);
  words.forEach((word, idx) => view.setUint32(idx * 4, word >>> 0, true));
  return buf;
}

/**
 * @param {unknown} value
 * @returns {Uint8Array}
 */
function toBytes(value) {
  if (value instanceof Uint8Array) {
    return value;
  }
  if (value instanceof ArrayBuffer) {
    return new Uint8Array(value);
  }
  return new Uint8Array(/** @type {ArrayLike<number>} */ (value || []));
}

/**
 * @param {Uint8Array} frame
 */
function frameView(frame) {
  return new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
}

/**
 * Encodes a `math` RGBA rasterization request (`OPCODE_MATH_RGBA = 8`).
 *
 * @param {TextEncoder} encoder
 * @param {{ display?: boolean, fontSizePt?: number, paddingPt?: number, scaleFactor?: number, colorCss?: string, latex?: string, source?: string }} msg
 * @returns {Uint8Array[]}
 */
function encodeMathRgbaParts(encoder, msg) {
  const colorBytes = encoder.encode(String(msg.colorCss || '#000000'));
  const latexBytes = encoder.encode(String(msg.latex ?? msg.source ?? ''));
  const head = new Uint8Array(15);
  const view = new DataView(head.buffer);
  head[0] = msg.display ? 1 : 0;
  view.setFloat32(1, Number(msg.fontSizePt) || 16.0, true);
  view.setFloat32(
    5,
    Number.isFinite(Number(msg.paddingPt))
      ? Number(msg.paddingPt)
      : msg.display
        ? 4.0
        : 1.5,
    true
  );
  view.setFloat32(9, Number(msg.scaleFactor) || 2.0, true);
  view.setUint16(13, colorBytes.length, true);
  return [head, colorBytes, latexBytes];
}

/**
 * Starts a dedicated preview Web Worker for one capability (`mermaid`, `math`,
 * `typst`, or `pdf`), reading its pinned `.wasm` URL from
 * `globalThis.AFFINE_WORKER_WASM_URL`.
 *
 * Messages that arrive before the module is ready wait on one shared start-up
 * promise and then run in arrival order. Each request runs synchronously after
 * that, so a `pdf_open`, `pdf_render`, `pdf_close` sequence keeps its order.
 *
 * @param {'mermaid' | 'math' | 'typst' | 'pdf'} kind
 */
export function startPreviewWorker(kind) {
  if (!KINDS.has(kind)) {
    throw new Error(`Unsupported preview worker kind: ${kind}`);
  }
  /** @type {Promise<import('../wasm-scalar-rpc.js').WorkerAbi> | null} */
  let abiPromise = null;

  function ensureAbi() {
    if (!abiPromise) {
      const wasmUrl =
        /** @type {{ AFFINE_WORKER_WASM_URL?: string }} */ (
          /** @type {unknown} */ (globalThis)
        ).AFFINE_WORKER_WASM_URL;
      if (!wasmUrl) {
        return Promise.reject(
          new Error('Missing globalThis.AFFINE_WORKER_WASM_URL')
        );
      }
      abiPromise = loadWorkerAbi(wasmUrl).catch(err => {
        abiPromise = null;
        throw err;
      });
    }
    return abiPromise;
  }

  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  /**
   * Runs one request and returns the response frame view. Throws the worker
   * error text for a failure frame.
   *
   * @param {import('../wasm-scalar-rpc.js').WorkerAbi} abi
   * @param {number} opcode
   * @param {Uint8Array[]} parts
   * @param {number} minLength
   */
  function call(abi, opcode, parts, minLength) {
    const frame = invokeScalarRpc(abi, opcode, parts);
    if (frame.length === 0 || frame[0] !== 1) {
      throw new Error(decoder.decode(frame.subarray(1)) || 'worker error');
    }
    if (frame.length < minLength) {
      throw new Error(`Truncated worker response (${frame.length} B)`);
    }
    return frame;
  }

  /**
   * Copies `widthPx * heightPx * 4` RGBA bytes after `headerBytes` out of
   * linear memory into a compact buffer that the caller can transfer.
   *
   * @param {Uint8Array} frame
   * @param {number} headerBytes
   * @param {number} widthPx
   * @param {number} heightPx
   */
  function copyRgba(frame, headerBytes, widthPx, heightPx) {
    const expected = widthPx * heightPx * 4;
    if (frame.byteLength - headerBytes !== expected) {
      throw new Error(
        `RGBA length mismatch: got ${frame.byteLength - headerBytes}, expected ${expected}`
      );
    }
    return frame.slice(headerBytes);
  }

  /**
   * @param {import('../wasm-scalar-rpc.js').WorkerAbi} abi
   * @param {Record<string, any>} msg
   * @returns {{ result: Record<string, unknown>, transfer: Transferable[] }}
   */
  function handle(abi, msg) {
    if (msg.op === 'register_font') {
      const frame = call(
        abi,
        OPCODE_REGISTER_FONT,
        [toBytes(msg.fontBytes)],
        5
      );
      return {
        result: { faceCount: frameView(frame).getUint32(1, true) },
        transfer: [],
      };
    }
    if (kind === 'pdf') {
      const docId = Number(msg.docId) >>> 0;
      if (msg.op === 'pdf_open') {
        const frame = call(
          abi,
          OPCODE_PDF_OPEN,
          [u32Words(docId), toBytes(msg.pdfBytes)],
          5
        );
        return {
          result: { kind, pageCount: frameView(frame).getUint32(1, true) },
          transfer: [],
        };
      }
      if (msg.op === 'pdf_render') {
        const head = u32Words(docId, Number(msg.pageIndex ?? 0), 0);
        new DataView(head.buffer).setFloat32(8, Number(msg.scale) || 1, true);
        const frame = call(
          abi,
          OPCODE_PDF_RENDER,
          [head],
          PDF_PAGE_HEADER_BYTES
        );
        const view = frameView(frame);
        const pageCount = view.getUint32(1, true);
        const widthPx = view.getUint32(5, true);
        const heightPx = view.getUint32(9, true);
        const rgba = copyRgba(frame, PDF_PAGE_HEADER_BYTES, widthPx, heightPx);
        return {
          result: { kind, pageCount, widthPx, heightPx, rgba },
          transfer: [rgba.buffer],
        };
      }
      if (msg.op === 'pdf_close') {
        call(abi, OPCODE_PDF_CLOSE, [u32Words(docId)], 1);
        return { result: { kind }, transfer: [] };
      }
      throw new Error(`Unsupported pdf worker op: ${String(msg.op)}`);
    }
    if (kind === 'math' && msg.op === 'rgba') {
      const frame = call(
        abi,
        OPCODE_MATH_RGBA,
        encodeMathRgbaParts(encoder, msg),
        MATH_RGBA_HEADER_BYTES
      );
      const view = frameView(frame);
      const widthPx = view.getUint32(13, true);
      const heightPx = view.getUint32(17, true);
      const rgba = copyRgba(frame, MATH_RGBA_HEADER_BYTES, widthPx, heightPx);
      return {
        result: {
          kind,
          widthPt: view.getFloat32(1, true),
          ascentPt: view.getFloat32(5, true),
          descentPt: view.getFloat32(9, true),
          widthPx,
          heightPx,
          rgba,
        },
        transfer: [rgba.buffer],
      };
    }
    if (kind === 'typst') {
      const frame = call(
        abi,
        OPCODE_TYPST_SVG,
        [
          u32Words(Number(msg.pageIndex ?? 0)),
          encoder.encode(String(msg.source ?? '')),
        ],
        5
      );
      return {
        result: {
          kind,
          pageCount: frameView(frame).getUint32(1, true),
          svg: decoder.decode(frame.subarray(5)),
        },
        transfer: [],
      };
    }
    /** @type {Uint8Array[]} */
    let parts;
    let opcode = OPCODE_MATH_SVG;
    if (kind === 'mermaid') {
      opcode = OPCODE_MERMAID_SVG;
      const themeTag = msg.theme === 'light' ? 1 : msg.theme === 'dark' ? 2 : 0;
      parts = [
        Uint8Array.of(themeTag),
        encoder.encode(String(msg.source ?? '')),
      ];
    } else {
      parts = [encoder.encode(String(msg.latex ?? msg.source ?? ''))];
    }
    const frame = call(abi, opcode, parts, 1);
    return {
      result: { kind, svg: decoder.decode(frame.subarray(1)) },
      transfer: [],
    };
  }

  globalThis.addEventListener('message', async event => {
    const msg = event?.data;
    if (!msg || typeof msg !== 'object') {
      return;
    }
    const id = msg.id ?? null;
    try {
      const abi = await ensureAbi();
      const { result, transfer } = handle(abi, msg);
      globalThis.postMessage({ id, ok: true, result }, transfer);
    } catch (error) {
      globalThis.postMessage({
        id,
        ok: false,
        error: error instanceof Error ? error.message : String(error),
      });
    }
  });
}

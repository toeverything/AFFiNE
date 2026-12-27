// @ts-check

/**
 * Lazy on-demand client for the pure-Rust `hayro` PDF Web Worker.
 * Spawns zero workers and fetches zero `.wasm` bytes until a caller requests
 * a PDF page count or page render.
 */

/**
 * @typedef {Object} PdfRenderedPage
 * @property {number} pageCount
 * @property {number} widthPx
 * @property {number} heightPx
 * @property {Uint8Array} rgba
 * @property {number} scale
 * @property {boolean} fromCache
 */

/**
 * @typedef {Object} PdfWorkerLike
 * @property {(message: unknown, transfer?: Transferable[]) => void} postMessage
 * @property {(type: string, listener: (event: MessageEvent) => void) => void} addEventListener
 * @property {(type: string, listener: (event: MessageEvent) => void) => void} removeEventListener
 * @property {() => void} [terminate]
 */

/**
 * @typedef {Object} PdfWorkerLoaderLike
 * @property {(kind: 'pdf') => PdfWorkerLike} loadWorker
 * @property {(kind: 'pdf') => boolean} [hasLoadedWorker]
 * @property {(kind: 'pdf') => boolean} [terminateWorker]
 */

const DEFAULT_MAX_CACHE_BYTES = 16 * 1024 * 1024;
const MIN_RENDER_SCALE = 0.25;
const MAX_RENDER_SCALE = 4;

/**
 * Clamps and normalizes a numeric render scale to match worker rasterization
 * bounds (`[0.25, 4.0]`).
 *
 * @param {number | undefined} scale
 * @returns {number}
 */
function normalizeScale(scale) {
  if (typeof scale !== 'number' || !Number.isFinite(scale) || scale <= 0) {
    return 1;
  }
  const clamped = Math.min(MAX_RENDER_SCALE, Math.max(MIN_RENDER_SCALE, scale));
  return Math.round(clamped * 100) / 100;
}

/**
 * Builds the deterministic cache and deduplication key for a PDF page render.
 *
 * @param {string} docKey
 * @param {number} pageIndex
 * @param {number} scale
 * @returns {string}
 */
export function buildPdfPageCacheKey(docKey, pageIndex, scale) {
  return `${docKey}:${pageIndex}:${normalizeScale(scale)}`;
}

/**
 * One `docKey` and the PDF bytes it was last opened with.
 *
 * @typedef {Object} PdfDocEntry
 * @property {WeakRef<Uint8Array>} bytes The caller's bytes. Only identity is kept, never a copy.
 * @property {number} byteLength
 * @property {number | null} docId Handle in the current worker, or `null` when not open there.
 * @property {number | undefined} pageCount
 * @property {Promise<number> | null} opened Answer to the last `pdf_open`, with the page count.
 * @property {number} inFlight Worker requests not answered yet.
 * @property {number} waiters Callers waiting for room in the open budget.
 */

const MAX_OPEN_DOCS = 8;
const MAX_OPEN_DOC_BYTES = 256 * 1024 * 1024;
const MAX_KNOWN_DOCS = 64;
const MAX_DOC_ID = 0xffffffff;

/**
 * Tells whether `next` holds the same PDF as the bytes an entry was opened
 * with. The same object is the same PDF. Another object is compared byte for
 * byte while the first one is still alive, and is a different PDF otherwise.
 *
 * @param {PdfDocEntry} entry
 * @param {Uint8Array} next
 */
function holdsSameBytes(entry, next) {
  const prev = entry.bytes.deref();
  if (prev === next) {
    return true;
  }
  if (!prev || prev.byteLength !== next.byteLength) {
    return false;
  }
  for (let i = 0; i < next.byteLength; i += 1) {
    if (prev[i] !== next[i]) {
      return false;
    }
  }
  entry.bytes = new WeakRef(next);
  return true;
}

/**
 * Creates a lazy PDF preview client with request multiplexing, in-flight
 * deduplication, Transferable zero-copy RGBA delivery, and byte-bounded LRU
 * eviction for offscreen pages.
 *
 * The worker keeps each opened PDF parsed under a `docId` that this client
 * assigns. The bytes cross to the worker once per open. At most
 * `MAX_OPEN_DOCS` documents and `MAX_OPEN_DOC_BYTES` are open at any time.
 * An open closes least recently used documents with no unanswered request,
 * and only when that makes room. Otherwise it waits until a request is
 * answered or a document closes. Empty documents and documents larger than
 * `MAX_OPEN_DOC_BYTES` never go to the worker.
 *
 * @param {Object} options
 * @param {PdfWorkerLoaderLike} options.workerLoader
 * @param {number} [options.maxCacheBytes]
 */
export function createPdfPreviewClient(options) {
  const workerLoader = options.workerLoader;
  const maxCacheBytes = Math.max(
    1,
    options.maxCacheBytes ?? DEFAULT_MAX_CACHE_BYTES
  );

  /** @type {PdfWorkerLike | null} */
  let worker = null;
  /** @type {(() => void) | null} */
  let detachWorker = null;
  let disposed = false;
  let nextRequestId = 1;
  let nextDocId = 1;
  let totalCacheBytes = 0;
  let evictions = 0;
  let dedupHits = 0;
  let cacheHits = 0;

  /** @type {Map<number, { resolve: (value: any) => void, reject: (error: Error) => void }>} */
  const pendingRpc = new Map();

  /** @type {Map<string, Promise<PdfRenderedPage>>} */
  const inFlightRenders = new Map();

  /** Known documents by `docKey`, least recently used first. @type {Map<string, PdfDocEntry>} */
  const docs = new Map();

  /** @type {Map<string, { pageCount: number, widthPx: number, heightPx: number, rgba: Uint8Array, scale: number, byteLength: number }>} */
  const lruCache = new Map();

  /** @type {Set<string>} */
  let visibleKeys = new Set();

  /** Opens that wait for room in the open budget. @type {(() => void)[]} */
  let openWaiters = [];

  function wakeOpenWaiters() {
    const waiters = openWaiters;
    openWaiters = [];
    for (const wake of waiters) {
      wake();
    }
  }

  /**
   * Stops listening to the current worker, terminates it, and fails every
   * unanswered request. Every document then counts as closed.
   *
   * @param {Error} err
   */
  function dropWorker(err) {
    const rpcs = Array.from(pendingRpc.values());
    pendingRpc.clear();
    if (worker) {
      const deadWorker = worker;
      worker = null;
      detachWorker?.();
      detachWorker = null;
      if (typeof workerLoader.terminateWorker === 'function') {
        workerLoader.terminateWorker('pdf');
      } else {
        deadWorker.terminate?.();
      }
    }
    for (const entry of docs.values()) {
      entry.docId = null;
    }
    nextDocId = 1;
    for (const rpc of rpcs) {
      rpc.reject(err);
    }
    wakeOpenWaiters();
  }

  function ensureWorker() {
    if (disposed) {
      throw new Error('PDF preview client is disposed');
    }
    if (!worker) {
      const ownWorker = workerLoader.loadWorker('pdf');
      /** @param {MessageEvent} event */
      const onMessage = event => {
        if (ownWorker !== worker) {
          return;
        }
        const msg = event?.data;
        if (!msg || typeof msg !== 'object') {
          return;
        }
        const entry = pendingRpc.get(msg.id);
        if (!entry) {
          return;
        }
        pendingRpc.delete(msg.id);
        if (msg.ok) {
          entry.resolve(msg.result);
        } else {
          entry.reject(new Error(msg.error || 'PDF worker request failed'));
        }
      };
      /** @param {Event} event */
      const onError = event => {
        if (ownWorker !== worker) {
          return;
        }
        const message =
          /** @type {{ message?: string }} */ (
            /** @type {unknown} */ (event)
          )?.message || `PDF worker ${event?.type || 'error'}`;
        dropWorker(new Error(message));
      };
      ownWorker.addEventListener('message', onMessage);
      ownWorker.addEventListener('error', onError);
      ownWorker.addEventListener('messageerror', onError);
      detachWorker = () => {
        ownWorker.removeEventListener('message', onMessage);
        ownWorker.removeEventListener('error', onError);
        ownWorker.removeEventListener('messageerror', onError);
      };
      worker = ownWorker;
    }
    return worker;
  }

  /**
   * Sends one RPC message over the lazily spawned PDF worker.
   *
   * @param {Record<string, unknown>} payload
   * @returns {Promise<any>}
   */
  function sendRpc(payload) {
    const activeWorker = ensureWorker();
    const id = nextRequestId++;
    return new Promise((resolve, reject) => {
      pendingRpc.set(id, { resolve, reject });
      activeWorker.postMessage({ ...payload, id });
    });
  }

  /**
   * Sends one RPC for a document and keeps it open while the RPC is unanswered.
   *
   * @param {PdfDocEntry} entry
   * @param {Record<string, unknown>} payload
   */
  function sendDocRpc(entry, payload) {
    entry.inFlight += 1;
    return sendRpc(payload).finally(() => {
      entry.inFlight -= 1;
      if (entry.inFlight === 0) {
        pruneKnownDocs();
        wakeOpenWaiters();
      }
    });
  }

  /** @param {string} docKey */
  function dropCachedPages(docKey) {
    const prefix = `${docKey}:`;
    for (const [key, item] of lruCache) {
      if (key.startsWith(prefix)) {
        lruCache.delete(key);
        totalCacheBytes -= item.byteLength;
      }
    }
    for (const key of inFlightRenders.keys()) {
      if (key.startsWith(prefix)) {
        inFlightRenders.delete(key);
      }
    }
  }

  /**
   * Trims idle known document entries down to `MAX_KNOWN_DOCS`, keeping
   * open, in-flight, waiting, and `keepEntry` entries intact.
   *
   * @param {PdfDocEntry} [keepEntry]
   */
  function pruneKnownDocs(keepEntry) {
    if (docs.size <= MAX_KNOWN_DOCS) {
      return;
    }
    for (const [key, known] of docs) {
      if (docs.size <= MAX_KNOWN_DOCS) {
        break;
      }
      if (
        known !== keepEntry &&
        known.docId === null &&
        known.inFlight === 0 &&
        known.waiters === 0
      ) {
        docs.delete(key);
        dropCachedPages(key);
      }
    }
  }

  /**
   * @param {PdfDocEntry} entry
   * @param {PdfDocEntry} [keepEntry]
   */
  function closeDoc(entry, keepEntry) {
    if (entry.docId === null) {
      return;
    }
    const docId = entry.docId;
    entry.docId = null;
    sendRpc({ op: 'pdf_close', docId }).catch(() => {});
    pruneKnownDocs(keepEntry);
    wakeOpenWaiters();
  }

  /**
   * Makes room for `entry` in the open budget. Closes least recently used
   * open documents with no unanswered request, but only when closing them
   * makes `entry` fit. Returns whether `entry` fits.
   *
   * @param {PdfDocEntry} entry
   */
  function admitOpen(entry) {
    let openDocs = 0;
    let openBytes = 0;
    /** @type {PdfDocEntry[]} */
    const idle = [];
    for (const known of docs.values()) {
      if (known.docId !== null) {
        openDocs += 1;
        openBytes += known.byteLength;
        if (known.inFlight === 0) {
          idle.push(known);
        }
      }
    }
    const fits = () =>
      openDocs < MAX_OPEN_DOCS &&
      openBytes + entry.byteLength <= MAX_OPEN_DOC_BYTES;
    const victims = [];
    for (const known of idle) {
      if (fits()) {
        break;
      }
      victims.push(known);
      openDocs -= 1;
      openBytes -= known.byteLength;
    }
    if (!fits()) {
      return false;
    }
    for (const victim of victims) {
      closeDoc(victim, entry);
    }
    return true;
  }

  /**
   * Returns the entry of `docKey` for `pdfBytes`. New bytes for a known
   * `docKey` replace its entry and drop its page count, cached pages and
   * shared in-flight renders.
   *
   * @param {string} docKey
   * @param {Uint8Array} pdfBytes
   * @returns {PdfDocEntry}
   */
  function resolveDoc(docKey, pdfBytes) {
    let entry = docs.get(docKey);
    if (entry && !holdsSameBytes(entry, pdfBytes)) {
      const hadWaiters = entry.waiters > 0;
      docs.delete(docKey);
      dropCachedPages(docKey);
      closeDoc(entry);
      if (hadWaiters) {
        wakeOpenWaiters();
      }
      entry = undefined;
    }
    if (entry) {
      docs.delete(docKey);
    } else {
      entry = {
        bytes: new WeakRef(pdfBytes),
        byteLength: pdfBytes.byteLength,
        docId: null,
        pageCount: undefined,
        opened: null,
        inFlight: 0,
        waiters: 0,
      };
    }
    docs.set(docKey, entry);
    pruneKnownDocs(entry);
    return entry;
  }

  /**
   * Opens `entry` in the current worker unless it is open there, and returns
   * its `docId`, or `null` when the open budget has no room now. The open
   * message goes out before any render of the same document, so renders
   * follow at once without waiting for its answer.
   *
   * @param {string} docKey
   * @param {PdfDocEntry} entry
   * @param {Uint8Array} pdfBytes
   * @returns {number | null}
   */
  function openDoc(docKey, entry, pdfBytes) {
    ensureWorker();
    if (entry.docId !== null) {
      return entry.docId;
    }
    if (nextDocId > MAX_DOC_ID) {
      dropWorker(new Error('PDF worker restarted after its last document id'));
      ensureWorker();
    }
    if (!admitOpen(entry)) {
      return null;
    }
    const docId = nextDocId++;
    entry.docId = docId;
    const opened = sendDocRpc(entry, { op: 'pdf_open', docId, pdfBytes }).then(
      result => {
        const count = Number(result.pageCount ?? 0);
        if (docs.get(docKey) === entry) {
          entry.pageCount = count;
        }
        return count;
      },
      err => {
        // The worker holds no document for a failed open.
        if (entry.docId === docId) {
          entry.docId = null;
          pruneKnownDocs();
          wakeOpenWaiters();
        }
        throw err;
      }
    );
    // Callers that need the page count read `entry.opened`; nobody else must see a rejection.
    opened.catch(() => {});
    entry.opened = opened;
    return docId;
  }

  /**
   * Opens `entry` and calls `send` with its `docId`: at once when the open
   * budget has room, or after a request is answered or a document closes.
   *
   * @template T
   * @param {string} docKey
   * @param {PdfDocEntry} entry
   * @param {Uint8Array} pdfBytes
   * @param {(docId: number) => Promise<T>} send
   * @returns {Promise<T>}
   */
  function withOpenDoc(docKey, entry, pdfBytes, send) {
    const docId = openDoc(docKey, entry, pdfBytes);
    if (docId !== null) {
      return send(docId);
    }
    entry.waiters += 1;
    return new Promise(resolve => openWaiters.push(resolve)).then(() => {
      entry.waiters -= 1;
      if (disposed) {
        throw new Error('PDF preview client is disposed');
      }
      if (docs.get(docKey) !== entry) {
        throw new Error('PDF bytes changed before the document opened');
      }
      return withOpenDoc(docKey, entry, pdfBytes, send);
    });
  }

  /**
   * @param {Uint8Array} pdfBytes
   * @returns {Error | null}
   */
  function rejectSize(pdfBytes) {
    const size = pdfBytes?.byteLength ?? 0;
    if (size > 0 && size <= MAX_OPEN_DOC_BYTES) {
      return null;
    }
    return new Error(
      `PDF of ${size} B is outside the 1..${MAX_OPEN_DOC_BYTES} B worker limit`
    );
  }

  /**
   * Evicts least-recently-used entries until `totalCacheBytes <= maxCacheBytes`.
   * Prefers evicting offscreen keys before visible keys.
   *
   * @param {string} [protectedKey]
   */
  function enforceCacheBudget(protectedKey) {
    if (totalCacheBytes <= maxCacheBytes) {
      return;
    }
    // Pass 1: evict offscreen entries from oldest to newest.
    for (const [key, item] of lruCache.entries()) {
      if (totalCacheBytes <= maxCacheBytes) {
        return;
      }
      if (key === protectedKey || visibleKeys.has(key)) {
        continue;
      }
      lruCache.delete(key);
      totalCacheBytes -= item.byteLength;
      evictions += 1;
    }
    // Pass 2: if still over budget, evict oldest entries except the just-inserted key.
    for (const [key, item] of lruCache.entries()) {
      if (totalCacheBytes <= maxCacheBytes) {
        return;
      }
      if (key === protectedKey) {
        continue;
      }
      lruCache.delete(key);
      totalCacheBytes -= item.byteLength;
      evictions += 1;
    }
  }

  /**
   * Updates the set of currently visible page cache keys so offscreen pages
   * are evicted first under memory pressure.
   *
   * @param {Iterable<string>} keys
   */
  function setVisibleKeys(keys) {
    visibleKeys = new Set(keys);
  }

  /**
   * Returns the page count for a PDF document, lazily spawning `pdf-worker`
   * on the first uncached request.
   *
   * @param {{ docKey: string, pdfBytes: Uint8Array }} params
   * @returns {Promise<number>}
   */
  function getPageCount(params) {
    if (disposed) {
      return Promise.reject(new Error('PDF preview client is disposed'));
    }
    const sizeError = rejectSize(params.pdfBytes);
    if (sizeError) {
      return Promise.reject(sizeError);
    }
    const entry = resolveDoc(params.docKey, params.pdfBytes);
    if (entry.pageCount !== undefined) {
      cacheHits += 1;
      return Promise.resolve(entry.pageCount);
    }
    if (entry.docId !== null && entry.opened) {
      dedupHits += 1;
      return entry.opened;
    }
    return withOpenDoc(
      params.docKey,
      entry,
      params.pdfBytes,
      () => /** @type {Promise<number>} */ (entry.opened)
    );
  }

  /**
   * Renders one PDF page to RGBA pixels, deduplicating concurrent requests for
   * the same `(docKey, pageIndex, scale)` and caching results under the byte
   * budget.
   *
   * @param {{ docKey: string, pdfBytes: Uint8Array, pageIndex: number, scale?: number }} params
   * @returns {Promise<PdfRenderedPage>}
   */
  function renderPage(params) {
    if (disposed) {
      return Promise.reject(new Error('PDF preview client is disposed'));
    }
    const sizeError = rejectSize(params.pdfBytes);
    if (sizeError) {
      return Promise.reject(sizeError);
    }
    const entry = resolveDoc(params.docKey, params.pdfBytes);
    const scale = normalizeScale(params.scale);
    const cacheKey = buildPdfPageCacheKey(
      params.docKey,
      params.pageIndex,
      scale
    );

    const cached = lruCache.get(cacheKey);
    if (cached) {
      if (cached.rgba.byteLength === 0) {
        lruCache.delete(cacheKey);
        totalCacheBytes = Math.max(0, totalCacheBytes - cached.byteLength);
      } else {
        // Refresh LRU recency and return an owned copy so caller transfers cannot empty cache.
        lruCache.delete(cacheKey);
        lruCache.set(cacheKey, cached);
        cacheHits += 1;
        return Promise.resolve({
          pageCount: cached.pageCount,
          widthPx: cached.widthPx,
          heightPx: cached.heightPx,
          rgba: cached.rgba.slice(),
          scale: cached.scale,
          fromCache: true,
        });
      }
    }

    const wrapPrivateResult = shared =>
      shared.then(res => ({
        pageCount: res.pageCount,
        widthPx: res.widthPx,
        heightPx: res.heightPx,
        rgba: res.rgba.slice(),
        scale: res.scale,
        fromCache: false,
      }));

    const inFlight = inFlightRenders.get(cacheKey);
    if (inFlight) {
      dedupHits += 1;
      return wrapPrivateResult(inFlight);
    }

    const sharedPromise = withOpenDoc(
      params.docKey,
      entry,
      params.pdfBytes,
      docId => {
        const opened = entry.opened;
        return sendDocRpc(entry, {
          op: 'pdf_render',
          docId,
          pageIndex: params.pageIndex,
          scale,
        }).catch(async err => {
          // A failed open reports its parse error instead of the unknown docId error.
          await opened;
          throw err;
        });
      }
    )
      .then(result => {
        const rgba =
          result.rgba instanceof Uint8Array
            ? result.rgba
            : new Uint8Array(result.rgba);
        const pageCount = Number(result.pageCount);
        const widthPx = Number(result.widthPx);
        const heightPx = Number(result.heightPx);

        const byteLength = rgba.byteLength;
        if (docs.get(params.docKey) === entry) {
          entry.pageCount = pageCount;
          if (byteLength <= maxCacheBytes) {
            const prev = lruCache.get(cacheKey);
            if (prev) {
              totalCacheBytes -= prev.byteLength;
              lruCache.delete(cacheKey);
            }
            lruCache.set(cacheKey, {
              pageCount,
              widthPx,
              heightPx,
              rgba,
              scale,
              byteLength,
            });
            totalCacheBytes += byteLength;
            enforceCacheBudget(cacheKey);
          }
        }

        return {
          pageCount,
          widthPx,
          heightPx,
          rgba,
          scale,
          fromCache: false,
        };
      })
      .finally(() => {
        if (inFlightRenders.get(cacheKey) === sharedPromise) {
          inFlightRenders.delete(cacheKey);
        }
      });

    inFlightRenders.set(cacheKey, sharedPromise);
    return wrapPrivateResult(sharedPromise);
  }

  /**
   * Terminates the PDF worker, clears cached pixel buffers, and rejects any
   * remaining pending RPCs.
   */
  function dispose() {
    if (disposed) {
      return;
    }
    disposed = true;
    dropWorker(new Error('PDF preview client disposed'));
    inFlightRenders.clear();
    docs.clear();
    lruCache.clear();
    visibleKeys.clear();
    totalCacheBytes = 0;
  }

  return Object.freeze({
    getPageCount,
    renderPage,
    setVisibleKeys,
    dispose,
    getStats: () => {
      let openDocs = 0;
      for (const entry of docs.values()) {
        if (entry.docId !== null) openDocs += 1;
      }
      return {
        workerSpawned: worker !== null,
        disposed,
        activeRequests: pendingRpc.size,
        openDocs,
        cacheEntries: lruCache.size,
        cacheBytes: totalCacheBytes,
        maxCacheBytes,
        evictions,
        dedupHits,
        cacheHits,
      };
    },
  });
}

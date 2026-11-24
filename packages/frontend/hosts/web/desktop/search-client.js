// @ts-check

/**
 * The block search of Web Desktop on the page side.
 *
 * `start.js` imports this module at the first search, and the client starts
 * the search worker (`search-worker.js` with `search-worker.wasm`) at that
 * search too. A page that never searches loads neither.
 *
 * The worker keeps an index snapshot of each workspace store in the IndexedDB
 * database `affine-search-cache`.
 */

/** The IndexedDB database that keeps the index snapshots. */
export const SEARCH_CACHE_DB = 'affine-search-cache';
const SEARCH_CACHE_VERSION = 1;
/** The object store of the snapshots: `{ key: <store database name>, bytes }`. */
export const SEARCH_CACHE_STORE = 'indexes';

/**
 * @template T
 * @param {IDBRequest<T>} request
 * @returns {Promise<T>}
 */
function settled(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/**
 * Opens the snapshot cache. The connection closes itself when another
 * connection deletes or upgrades the database.
 *
 * @param {IDBFactory} indexedDB
 * @returns {Promise<IDBDatabase>}
 */
export function openSearchCache(indexedDB) {
  const request = indexedDB.open(SEARCH_CACHE_DB, SEARCH_CACHE_VERSION);
  request.onupgradeneeded = () => {
    if (!request.result.objectStoreNames.contains(SEARCH_CACHE_STORE)) {
      request.result.createObjectStore(SEARCH_CACHE_STORE, { keyPath: 'key' });
    }
  };
  return settled(request).then(db => {
    db.onversionchange = () => db.close();
    return db;
  });
}

/**
 * Deletes the snapshot of store `dbName`.
 *
 * @param {IDBDatabase} cache
 * @param {string} dbName
 */
export function deleteSearchSnapshot(cache, dbName) {
  const tx = cache.transaction(SEARCH_CACHE_STORE, 'readwrite');
  tx.objectStore(SEARCH_CACHE_STORE).delete(dbName);
  tx.commit?.();
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve(undefined);
    tx.onabort = () => reject(tx.error);
  });
}

/**
 * @typedef {{ docId: string, blockId: string, snippet: Array<{ text: string, matched: boolean }> }} BlockHit
 */

/** Initial delay before retrying a failed worker, doubled up to `WORKER_RETRY_MAX_MS`. */
export const WORKER_RETRY_BASE_MS = 2000;
/** Maximum cooldown between worker restart attempts. */
export const WORKER_RETRY_MAX_MS = 30000;

/**
 * Creates the page side of the block search.
 *
 * Each search gets a larger request ID. A new search rejects the searches that
 * wait, and the worker stops their work at its next step. When the browser
 * cannot start the worker, every search rejects at once. When the worker fails
 * to load or stops, searches reject during a bounded cooldown and retry after
 * it expires, while Quick Search shows its title results only.
 *
 * @param {{
 *   Worker?: typeof Worker,
 *   indexedDB?: IDBFactory,
 *   location?: { href: string },
 *   now?: () => number,
 * }} env
 * @param {{ script?: string, wasm?: string }} [assets] The URLs of
 * `workers.search` in the desktop manifest. Without them, the worker and its
 * Wasm module are `search-worker.js` and `search-worker.wasm` beside this
 * module.
 */
export function createSearchClient(env, assets = {}) {
  const base = env.location?.href ?? import.meta.url;
  const script = new URL(
    assets.script || new URL('./search-worker.js', import.meta.url).href,
    base
  ).href;
  const wasm = new URL(
    assets.wasm || new URL('./search-worker.wasm', script).href,
    base
  ).href;
  const now = typeof env.now === 'function' ? env.now : () => Date.now();

  /** @type {Worker | null} */
  let worker = null;
  let unavailable = false;
  let consecutiveFailures = 0;
  let retryAt = Number.NEGATIVE_INFINITY;
  let nextId = 0;
  /** @type {Map<number, { resolve: (hits: BlockHit[]) => void, reject: (error: Error) => void }>} */
  const waiting = new Map();
  /** The forgets that wait for the worker, which answer whether it deleted the snapshot. */
  /** @type {Map<number, (deleted: boolean) => void>} */
  const forgets = new Map();
  /** @param {Error} error */
  const rejectWaiting = error => {
    for (const { reject } of waiting.values()) reject(error);
    waiting.clear();
  };

  /**
   * @param {string} message
   * @param {boolean} [permanent]
   */
  const fail = (message, permanent = false) => {
    if (unavailable) return;
    const prev = worker;
    worker = null;
    if (prev) {
      prev.onmessage = null;
      prev.onerror = null;
      prev.onmessageerror = null;
      prev.terminate();
    }
    if (permanent) {
      unavailable = true;
    } else {
      consecutiveFailures += 1;
      const delay = Math.min(
        WORKER_RETRY_BASE_MS * 2 ** (consecutiveFailures - 1),
        WORKER_RETRY_MAX_MS
      );
      retryAt = now() + delay;
    }
    console.warn('AFFiNE Desktop searches titles only:', message);
    rejectWaiting(new Error(message));
    for (const done of forgets.values()) done(false);
    forgets.clear();
  };

  const start = () => {
    if (worker) return worker;
    if (unavailable || now() < retryAt) return null;
    const WorkerImpl = env.Worker;
    if (typeof WorkerImpl !== 'function') {
      fail('Web Workers are unavailable', true);
      return null;
    }
    /** @type {Worker} */
    let next;
    try {
      next = new WorkerImpl(script, {
        type: 'module',
        name: 'affine-search',
      });
    } catch (error) {
      fail(String(/** @type {Error} */ (error)?.message ?? error));
      return null;
    }
    worker = next;
    next.onmessage = ({ data }) => {
      if (worker !== next) return;
      if (data?.type === 'failed') {
        fail(String(data.message));
        return;
      }
      if (data?.type === 'forgotten') {
        consecutiveFailures = 0;
        retryAt = Number.NEGATIVE_INFINITY;
        forgets.get(data.id)?.(!data.message);
        forgets.delete(data.id);
        return;
      }
      const request = waiting.get(data?.id);
      if (!request) return;
      waiting.delete(data.id);
      if (data.type === 'hits') {
        consecutiveFailures = 0;
        retryAt = Number.NEGATIVE_INFINITY;
        request.resolve(data.hits);
      } else {
        request.reject(new Error(String(data.message)));
      }
    };
    next.onerror = event => {
      if (worker !== next) return;
      event?.preventDefault?.();
      fail(event?.message || 'The search worker stopped');
    };
    next.onmessageerror = () => {
      if (worker !== next) return;
      fail('The search worker sent an unreadable message');
    };
    next.postMessage({ type: 'init', wasm });
    return worker;
  };

  return {
    /**
     * Searches the blocks of workspace `workspaceId` in its store `dbName`.
     *
     * @param {string} dbName
     * @param {string} workspaceId
     * @param {string} query
     * @param {boolean} [changed] The page wrote to the store since its last
     * search, so the worker reads the clocks before this search.
     * @returns {Promise<BlockHit[]>}
     */
    searchBlocks(dbName, workspaceId, query, changed = false) {
      const target = start();
      if (!target) return Promise.reject(new Error('Block search is off'));
      rejectWaiting(new Error('A newer search replaced this search'));
      const id = ++nextId;
      return new Promise((resolve, reject) => {
        waiting.set(id, { resolve, reject });
        target.postMessage({
          type: 'search',
          id,
          dbName,
          workspaceId,
          query,
          changed,
        });
      });
    },
    /**
     * Releases the index slot of store `dbName` in a running worker while
     * keeping its snapshot in IndexedDB. Does nothing when no worker runs.
     *
     * @param {string} dbName
     */
    releaseStore(dbName) {
      if (!worker) return;
      worker.postMessage({ type: 'release', dbName });
    },
    /**
     * Deletes the index snapshot of store `dbName`, before a deletion of the
     * store. A running worker drops the index in memory and deletes the
     * snapshot, and the call resolves when it did.
     *
     * @param {string} dbName
     */
    async forgetStore(dbName) {
      if (worker) {
        const target = worker;
        const id = ++nextId;
        const deleted = await new Promise(resolve => {
          forgets.set(id, resolve);
          target.postMessage({ type: 'forget', id, dbName });
        });
        if (deleted) return;
      }
      const indexedDB = env.indexedDB;
      if (!indexedDB) return;
      // Without a search there is no cache, and nothing to create.
      const names = await indexedDB.databases?.();
      if (names && !names.some(({ name }) => name === SEARCH_CACHE_DB)) return;
      const cache = await openSearchCache(indexedDB);
      try {
        await deleteSearchSnapshot(cache, dbName);
      } finally {
        cache.close();
      }
    },
  };
}

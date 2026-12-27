// @ts-check

// The outbox of the telemetry batches of a Web shell.
//
// - A sealed batch goes into its own IndexedDB database at once, never into a workspace store.
//   Each record keeps the endpoint that it goes to, and an outbox reads, sends, and drops only
//   the records of its own endpoint.
// - A batch is sent with `fetch`, one at a time in the order of `batch_seq`: no batch goes out
//   while an older one is on its way. While the page goes hidden, the sends use `keepalive` and
//   take only batches that fit the keepalive body budget; the others wait in the database.
// - A `2xx` answer deletes the batch, and so does a `4xx` answer other than `408` and `429`,
//   which the server would refuse again. Any other answer or a network error keeps the batch,
//   and a later flush sends it again with the same `batch_id`.
// - The outbox holds at most `maxBatches` batches of its endpoint and drops the oldest first.
// - No function of the outbox rejects or throws, and the outbox emits no telemetry itself.

export const OUTBOX_DB_NAME = 'affine-telemetry-outbox';
export const OUTBOX_DB_VERSION = 1;
export const OUTBOX_STORE = 'batches';
/** The largest body that one keepalive flush sends in all (the browsers allow 64 KiB). */
export const KEEPALIVE_MAX_BYTES = 60 * 1024;
export const DEFAULT_MAX_BATCHES = 256;
export const BATCH_ID_HEADER = 'X-Telemetry-Batch-Id';
export const BATCH_SEQ_HEADER = 'X-Telemetry-Batch-Seq';

/**
 * @typedef {{
 *   endpoint: string,
 *   id: string,
 *   encoding: 'gzip' | 'identity',
 *   body: Uint8Array,
 * }} OutboxValue
 * @typedef {OutboxValue & { seq: number }} OutboxBatch
 * @typedef {'sent' | 'rejected' | 'kept'} SendResult
 * @typedef {{
 *   stored: number,
 *   sent: number,
 *   sendFailures: number,
 *   droppedOverflow: number,
 *   droppedRejected: number,
 *   errors: number,
 * }} OutboxStats
 * @typedef {{
 *   addEventListener(type: string, listener: () => void): void,
 *   removeEventListener(type: string, listener: () => void): void,
 *   visibilityState?: string,
 * }} VisibilityTarget
 */

/**
 * Whether the server refuses a batch for good: a `4xx` answer other than `408` and `429`.
 *
 * @param {number} status
 */
export function isPermanentRejection(status) {
  return status >= 400 && status < 500 && status !== 408 && status !== 429;
}

/**
 * Compress `bytes` with the native gzip `CompressionStream`. Returns `null` without the stream
 * or when the result is not smaller.
 *
 * @param {Uint8Array} bytes
 * @param {(typeof CompressionStream) | null | undefined} Compression
 * @returns {Promise<Uint8Array | null>}
 */
export async function gzipBatch(bytes, Compression) {
  if (!Compression) return null;
  try {
    const stream = new Blob([bytes])
      .stream()
      .pipeThrough(new Compression('gzip'));
    const out = new Uint8Array(await new Response(stream).arrayBuffer());
    return out.byteLength < bytes.byteLength ? out : null;
  } catch {
    return null;
  }
}

/**
 * @template T
 * @param {IDBRequest<T>} request
 * @returns {Promise<T>}
 */
function settle(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/**
 * @param {IDBTransaction} tx
 * @returns {Promise<void>}
 */
function finish(tx) {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
    tx.onabort = () => reject(tx.error ?? new Error('aborted'));
    tx.commit?.();
  });
}

/**
 * @param {IDBFactory} factory
 * @returns {Promise<IDBDatabase>}
 */
function openOutboxDb(factory) {
  return new Promise((resolve, reject) => {
    const request = factory.open(OUTBOX_DB_NAME, OUTBOX_DB_VERSION);
    request.onupgradeneeded = () => {
      const db = request.result;
      if (!db.objectStoreNames.contains(OUTBOX_STORE)) {
        db.createObjectStore(OUTBOX_STORE, { autoIncrement: true });
      }
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

function randomBatchId() {
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');
}

/**
 * Create the outbox that sends sealed telemetry batches to `endpoint`.
 *
 * @param {{
 *   endpoint: string | URL,
 *   indexedDB?: IDBFactory | null,
 *   fetch?: typeof fetch,
 *   CompressionStream?: (typeof CompressionStream) | null,
 *   maxBatches?: number,
 *   newBatchId?: () => string,
 * }} options
 */
export function createTelemetryOutbox({
  endpoint,
  indexedDB = globalThis.indexedDB,
  fetch: fetchImpl = globalThis.fetch?.bind(globalThis),
  CompressionStream: Compression = globalThis.CompressionStream,
  maxBatches = DEFAULT_MAX_BATCHES,
  newBatchId = randomBatchId,
}) {
  const url = String(endpoint);
  /** @type {OutboxStats} */
  const stats = {
    stored: 0,
    sent: 0,
    sendFailures: 0,
    droppedOverflow: 0,
    droppedRejected: 0,
    errors: 0,
  };
  /** @type {Map<number, OutboxBatch>} The stored batches of `url` by `batch_seq`. */
  const pending = new Map();
  /** @type {Set<number>} */
  const inFlight = new Set();
  /** @type {Promise<IDBDatabase | null> | null} */
  let dbPromise = null;
  /** @type {Promise<void>} Writes and deletes of the database, one at a time. */
  let writes = Promise.resolve();
  /** @type {Promise<number> | null} */
  let flushing = null;
  /** @type {Promise<void> | null} */
  let loadPromise = null;
  let loaded = false;
  let nextMemorySeq = 0;

  /** @returns {Promise<IDBDatabase | null>} */
  const database = () => {
    if (!dbPromise) {
      dbPromise = indexedDB
        ? openOutboxDb(indexedDB).catch(() => {
            stats.errors += 1;
            return null;
          })
        : Promise.resolve(null);
    }
    return dbPromise;
  };

  /**
   * @template T
   * @param {(db: IDBDatabase) => Promise<T>} task
   * @returns {Promise<T | null>}
   */
  const serialWrite = task => {
    const run = writes.then(async () => {
      const db = await database();
      if (!db) return null;
      try {
        return await task(db);
      } catch {
        stats.errors += 1;
        return null;
      }
    });
    writes = run.then(() => undefined);
    return run;
  };

  /**
   * Read the keys and the records of the store in one transaction step. Both requests start in
   * one task, so the transaction is still active for the second.
   *
   * @param {IDBObjectStore} store
   * @returns {Promise<Array<[number, OutboxValue | undefined]>>}
   */
  const readAll = async store => {
    const [keys, values] = await Promise.all([
      /** @type {Promise<number[]>} */ (settle(store.getAllKeys())),
      settle(store.getAll()),
    ]);
    return keys.map((seq, i) => [seq, values[i]]);
  };

  /** Read the batches of `url` that earlier pages left in the database, once. */
  const load = () => {
    loadPromise ??= serialWrite(async db => {
      const tx = db.transaction(OUTBOX_STORE, 'readonly');
      for (const [seq, value] of await readAll(tx.objectStore(OUTBOX_STORE))) {
        if (value?.endpoint === url && !pending.has(seq)) {
          pending.set(seq, { seq, ...value });
        }
      }
    }).then(() => {
      loaded = true;
    });
    return loadPromise;
  };

  /**
   * Forget a batch. A delete that fails leaves the record for a later page, which sends it
   * again with the same `batch_id`.
   *
   * @param {number} seq
   */
  const remove = async seq => {
    pending.delete(seq);
    await serialWrite(async db => {
      const tx = db.transaction(OUTBOX_STORE, 'readwrite');
      tx.objectStore(OUTBOX_STORE).delete(seq);
      await finish(tx);
    });
  };

  /** The `batch_seq` beyond the newest `maxBatches` of `seqs`. */
  const overflow = (/** @type {number[]} */ seqs) =>
    seqs.sort((a, b) => a - b).slice(0, Math.max(0, seqs.length - maxBatches));

  /**
   * Keep a batch in memory only, when the page has no IndexedDB.
   *
   * @param {OutboxValue} value
   */
  const keepInMemory = value => {
    nextMemorySeq += 1;
    const seq = nextMemorySeq;
    pending.set(seq, { seq, ...value });
    const dropped = overflow([...pending.keys()]);
    for (const key of dropped) pending.delete(key);
    stats.droppedOverflow += dropped.length;
    stats.stored += 1;
    return seq;
  };

  /**
   * Send one batch.
   *
   * @param {OutboxBatch} batch
   * @param {boolean} keepalive
   * @returns {Promise<SendResult>}
   */
  const send = async (batch, keepalive) => {
    inFlight.add(batch.seq);
    try {
      /** @type {Record<string, string>} */
      const headers = {
        'Content-Type': 'application/octet-stream',
        'Content-Encoding': batch.encoding,
        [BATCH_ID_HEADER]: batch.id,
        [BATCH_SEQ_HEADER]: String(batch.seq),
      };
      const response = await fetchImpl(url, {
        method: 'POST',
        body: batch.body,
        headers,
        keepalive,
        credentials: 'same-origin',
      });
      if (response.status >= 200 && response.status < 300) {
        stats.sent += 1;
        await remove(batch.seq);
        return 'sent';
      }
      stats.sendFailures += 1;
      if (isPermanentRejection(response.status)) {
        stats.droppedRejected += 1;
        await remove(batch.seq);
        return 'rejected';
      }
      return 'kept';
    } catch {
      stats.sendFailures += 1;
      return 'kept';
    } finally {
      inFlight.delete(batch.seq);
    }
  };

  /** The stored batches, oldest first, also those on their way. */
  const ordered = () => [...pending.values()].sort((a, b) => a.seq - b.seq);

  const outbox = {
    stats,

    /**
     * Store one sealed `ATEL` batch. Resolves its `batch_seq`, or `null` when it could not be
     * stored.
     *
     * @param {Uint8Array} bytes
     * @returns {Promise<number | null>}
     */
    async seal(bytes) {
      try {
        if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0)
          return null;
        // Copy before the first await: the bytes can be a view of a Wasm memory that grows.
        const raw = bytes.slice();
        const gzip = await gzipBatch(raw, Compression);
        /** @type {OutboxValue} */
        const value = gzip
          ? { endpoint: url, id: newBatchId(), encoding: 'gzip', body: gzip }
          : {
              endpoint: url,
              id: newBatchId(),
              encoding: 'identity',
              body: raw,
            };
        await load();
        if (!(await database())) return keepInMemory(value);
        return await serialWrite(async db => {
          const tx = db.transaction(OUTBOX_STORE, 'readwrite');
          const store = tx.objectStore(OUTBOX_STORE);
          const seq = /** @type {number} */ (await settle(store.add(value)));
          const own = (await readAll(store))
            .filter(([, stored]) => stored?.endpoint === url)
            .map(([key]) => key);
          const dropped = overflow(own);
          for (const key of dropped) store.delete(key);
          await finish(tx);
          for (const key of dropped) pending.delete(key);
          stats.droppedOverflow += dropped.length;
          stats.stored += 1;
          if (!dropped.includes(seq)) pending.set(seq, { seq, ...value });
          return seq;
        });
      } catch {
        stats.errors += 1;
        return null;
      }
    },

    /**
     * Send the stored batches one at a time in the order of `batch_seq`, also those sealed
     * while it runs. It stops at a batch that the server did not take and may take later, and
     * at a batch that a keepalive send has on its way. Resolves the number of batches that the
     * server took.
     *
     * @returns {Promise<number>}
     */
    flush() {
      if (flushing) return flushing;
      flushing = (async () => {
        let delivered = 0;
        try {
          await load();
          for (;;) {
            const next = ordered()[0];
            if (!next || inFlight.has(next.seq)) break;
            const result = await send(next, false);
            if (result === 'kept') break;
            if (result === 'sent') delivered += 1;
          }
        } catch {
          stats.errors += 1;
        }
        return delivered;
      })().finally(() => {
        flushing = null;
      });
      return flushing;
    },

    /**
     * Send the batches in memory with `keepalive`, oldest first, while their bodies fit
     * [`KEEPALIVE_MAX_BYTES`] together. It starts every request before it returns, because the
     * page can freeze right after it goes hidden. It sends nothing while the oldest batch is on
     * its way. A batch that does not fit, and every batch after it, waits in the database for
     * the next flush.
     *
     * @returns {Promise<SendResult>[]} One promise for each started request.
     */
    flushKeepalive() {
      /** @type {Promise<SendResult>[]} */
      const started = [];
      try {
        let budget = KEEPALIVE_MAX_BYTES;
        for (const batch of ordered()) {
          if (inFlight.has(batch.seq) || batch.body.byteLength > budget) break;
          budget -= batch.body.byteLength;
          started.push(send(batch, true));
        }
      } catch {
        stats.errors += 1;
      }
      return started;
    },

    /**
     * Read the batches of earlier pages, and send with `keepalive` when `target` goes hidden.
     * Returns the function that removes the listener.
     *
     * @param {VisibilityTarget} target
     */
    attach(target) {
      void load();
      const onVisibility = () => {
        if (target.visibilityState !== 'hidden') return;
        if (loaded) {
          outbox.flushKeepalive();
        } else {
          void load().then(() => outbox.flushKeepalive());
        }
      };
      target.addEventListener('visibilitychange', onVisibility);
      return () => target.removeEventListener('visibilitychange', onVisibility);
    },

    /** The `batch_seq` of the stored batches, oldest first. */
    pendingSeqs() {
      return [...pending.keys()].sort((a, b) => a - b);
    },

    /** Resolves once every write and delete that started has ended. */
    async idle() {
      await writes;
    },
  };
  return outbox;
}

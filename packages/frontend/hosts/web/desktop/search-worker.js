// @ts-check

/**
 * The block search worker of Web Desktop.
 *
 * The worker reads the nbstore IndexedDB store of a workspace in read-only
 * transactions and gives the documents to `search-worker.wasm`, which keeps
 * one block index for each store. It never writes to a store: it keeps index
 * snapshots in its own database `affine-search-cache`.
 *
 * - A store connection closes at once on `versionchange`, so a workspace
 *   deletion or a schema upgrade never waits for the worker.
 * - A message on the `idb:<store>` channel marks the store changed. The next
 *   search compares the document clocks with the index, reads only the pages
 *   whose clock changed, and gives the event loop a turn after each batch.
 *   Nothing runs between searches, except one snapshot write after a change.
 * - A search with a larger request ID stops an older search at its next step.
 */

import {
  bindWorkerAbi,
  buildStubImports,
  invokeScalarRpc,
} from '../src/wasm-scalar-rpc.js';
import {
  deleteSearchSnapshot,
  openSearchCache,
  SEARCH_CACHE_STORE,
} from './search-client.js';

/** The nbstore schema version that the worker reads (`IDB_SCHEMA_VERSION`). */
export const STORE_VERSION = 3;
/** The pages that one read transaction reads before the event loop gets a turn. */
export const PAGE_BATCH = 16;
/** Maximum number of live Wasm workspace indexes kept open at once. */
export const MAX_LIVE_SLOTS = 2;
/** The time after the last index change before the worker writes a snapshot. */
const SNAPSHOT_DELAY_MS = 2000;

const OPCODE_OPEN = 1;
const OPCODE_ROOT = 2;
const OPCODE_PLAN = 3;
const OPCODE_INDEX = 4;
const OPCODE_SEARCH = 5;
const OPCODE_CHECKPOINT = 6;
const OPCODE_PERSISTED = 7;
const OPCODE_CLOSE = 8;

/** The error of a search that a newer search replaced. */
export class SearchCancelled extends Error {
  constructor() {
    super('A newer search replaced this search');
    this.name = 'SearchCancelled';
  }
}

/**
 * @typedef {Object} BlockIndexPort The block indexes of `search-worker.wasm`,
 * by store database name. Stamps are opaque: `plan` gives them and `index`
 * takes them back.
 * @property {(key: string, workspaceId: string, snapshot: Uint8Array | null) => boolean} open
 * @property {(key: string, stamp: unknown, frames: Uint8Array[]) => void} root
 * @property {(key: string, clocks: Map<string, number>) => { root: unknown } | { removed: number, changed: Array<[string, unknown]> }} plan
 * @property {(key: string, docId: string, stamp: unknown, frames: Uint8Array[]) => void} index
 * @property {(key: string, query: string) => Array<{ docId: string, blockId: string, snippet: Array<{ text: string, matched: boolean }> }>} search
 * @property {(key: string) => { sequence: bigint, bytes: Uint8Array } | null} checkpoint
 * @property {(key: string, sequence: bigint) => void} persisted
 * @property {(key: string) => void} close
 */

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** Writes the fields of a request frame. */
class FrameWriter {
  constructor() {
    /** @type {Uint8Array[]} */
    this.parts = [];
  }

  /** @param {number} value */
  u32(value) {
    const part = new Uint8Array(4);
    new DataView(part.buffer).setUint32(0, value >>> 0, true);
    this.parts.push(part);
    return this;
  }

  /** @param {bigint} value */
  u64(value) {
    const part = new Uint8Array(8);
    new DataView(part.buffer).setBigUint64(0, value, true);
    this.parts.push(part);
    return this;
  }

  /** @param {bigint} value */
  i64(value) {
    const part = new Uint8Array(8);
    new DataView(part.buffer).setBigInt64(0, value, true);
    this.parts.push(part);
    return this;
  }

  /** @param {Uint8Array} value */
  bytes(value) {
    this.u32(value.byteLength);
    this.parts.push(value);
    return this;
  }

  /** @param {string} value */
  str(value) {
    return this.bytes(encoder.encode(value));
  }

  /** @param {Uint8Array[]} frames */
  frames(frames) {
    this.u32(frames.length);
    for (const frame of frames) this.bytes(frame);
    return this;
  }
}

/** Reads the fields of a response frame. It copies what it keeps. */
class FrameReader {
  /** @param {Uint8Array} bytes */
  constructor(bytes) {
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.bytes = bytes;
    this.at = 0;
  }

  u8() {
    return this.view.getUint8(this.at++);
  }

  u32() {
    const value = this.view.getUint32(this.at, true);
    this.at += 4;
    return value;
  }

  u64() {
    const value = this.view.getBigUint64(this.at, true);
    this.at += 8;
    return value;
  }

  i64() {
    const value = this.view.getBigInt64(this.at, true);
    this.at += 8;
    return value;
  }

  raw() {
    const len = this.u32();
    const value = this.bytes.subarray(this.at, this.at + len);
    this.at += len;
    return value;
  }

  str() {
    return decoder.decode(this.raw());
  }
}

/**
 * Binds the block indexes of a `search-worker.wasm` instance.
 *
 * @param {import('../src/wasm-scalar-rpc.js').WorkerAbi} abi
 * @returns {BlockIndexPort}
 */
export function createWasmIndexPort(abi) {
  /**
   * @param {number} opcode
   * @param {string} key
   * @param {(frame: FrameWriter) => void} [fields]
   */
  const call = (opcode, key, fields) => {
    const frame = new FrameWriter().str(key);
    fields?.(frame);
    const response = invokeScalarRpc(abi, opcode, frame.parts);
    if (response[0] !== 1) {
      throw new Error(decoder.decode(response.subarray(1)));
    }
    return new FrameReader(response.subarray(1));
  };
  return {
    open(key, workspaceId, snapshot) {
      const reader = call(OPCODE_OPEN, key, frame =>
        frame.str(workspaceId).bytes(snapshot ?? new Uint8Array())
      );
      return reader.u8() === 1;
    },
    root(key, stamp, frames) {
      call(OPCODE_ROOT, key, frame =>
        frame.i64(/** @type {bigint} */ (stamp)).frames(frames)
      );
    },
    plan(key, clocks) {
      const reader = call(OPCODE_PLAN, key, frame => {
        frame.u32(clocks.size);
        for (const [docId, ms] of clocks) {
          frame.str(docId).i64(BigInt(Math.trunc(ms)));
        }
      });
      if (reader.u8() === 0) return { root: reader.i64() };
      const removed = reader.u32();
      /** @type {Array<[string, unknown]>} */
      const changed = [];
      for (let count = reader.u32(); count > 0; count--) {
        changed.push([reader.str(), reader.i64()]);
      }
      return { removed, changed };
    },
    index(key, docId, stamp, frames) {
      call(OPCODE_INDEX, key, frame =>
        frame.str(docId).i64(/** @type {bigint} */ (stamp)).frames(frames)
      );
    },
    search(key, query) {
      const reader = call(OPCODE_SEARCH, key, frame => frame.str(query));
      const hits = [];
      for (let count = reader.u32(); count > 0; count--) {
        const docId = reader.str();
        const blockId = reader.str();
        const snippet = [];
        for (let parts = reader.u32(); parts > 0; parts--) {
          const matched = reader.u8() === 1;
          snippet.push({ text: reader.str(), matched });
        }
        hits.push({ docId, blockId, snippet });
      }
      return hits;
    },
    checkpoint(key) {
      const reader = call(OPCODE_CHECKPOINT, key);
      if (reader.u8() === 0) return null;
      const sequence = reader.u64();
      return { sequence, bytes: reader.raw().slice() };
    },
    persisted(key, sequence) {
      call(OPCODE_PERSISTED, key, frame => frame.u64(sequence));
    },
    close(key) {
      call(OPCODE_CLOSE, key);
    },
  };
}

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

/** @param {unknown} value */
function timeOf(value) {
  if (value instanceof Date) return value.getTime();
  return typeof value === 'number' ? value : Number.NaN;
}

/** @param {ArrayBuffer | ArrayBufferView | null | undefined} bin */
function frameOf(bin) {
  if (!bin?.byteLength) return null;
  if (bin instanceof Uint8Array) return bin;
  if (ArrayBuffer.isView(bin)) {
    return new Uint8Array(bin.buffer, bin.byteOffset, bin.byteLength);
  }
  return new Uint8Array(bin);
}

/**
 * Reads the frames of each document in `docIds` in one read-only transaction:
 * the snapshot first, then the updates in time order.
 *
 * @param {IDBDatabase} db
 * @param {string[]} docIds
 * @returns {Promise<Map<string, Uint8Array[]>>}
 */
async function readDocFrames(db, docIds) {
  const tx = db.transaction(['snapshots', 'updates'], 'readonly');
  const snapshots = tx.objectStore('snapshots');
  const updates = tx.objectStore('updates').index('docId');
  const read = await Promise.all(
    docIds.map(docId =>
      Promise.all([
        settled(snapshots.get(docId)),
        settled(updates.getAll(docId)),
      ])
    )
  );
  /** @type {Map<string, Uint8Array[]>} */
  const frames = new Map();
  docIds.forEach((docId, at) => {
    const [snapshot, docUpdates] = read[at];
    const list = [];
    const first = frameOf(snapshot?.bin);
    if (first) list.push(first);
    // `getAll` returns the updates in key order. A stable sort keeps it for
    // equal times.
    const ordered = docUpdates
      .map(update => ({
        ms: timeOf(update.createdAt),
        bin: frameOf(update.bin),
      }))
      .sort((a, b) => a.ms - b.ms);
    for (const { bin } of ordered) if (bin) list.push(bin);
    frames.set(docId, list);
  });
  return frames;
}

/**
 * @typedef {Object} StoreSlot
 * @property {string} key The key of the index in the port. Each slot has a
 * key of its own, so the index of a forgotten store never meets a new one.
 * @property {string} dbName
 * @property {string} workspaceId
 * @property {Promise<boolean>} ready Resolves `true` once the index is open,
 * or `false` when it did not open or the store was forgotten first.
 * @property {BroadcastChannel | null} channel
 * @property {boolean} dirty The store can hold changes that the index lacks.
 * @property {Promise<boolean> | null} reconciling The reconciliation that runs.
 * @property {ReturnType<typeof setTimeout> | undefined} snapshotTimer
 * @property {Set<number>} activeSearches
 * @property {Array<() => void>} idleWaiters
 * @property {boolean} gone The store was forgotten or released.
 * @property {boolean} forgotten The store was deleted, so keep no snapshot.
 * @property {boolean} closed `index.close` already ran for this slot.
 */

/**
 * Creates the search engine of the worker over an index port.
 *
 * @param {{
 *   index: BlockIndexPort,
 *   indexedDB: IDBFactory,
 *   BroadcastChannel?: typeof BroadcastChannel,
 *   setTimeout?: typeof setTimeout,
 *   clearTimeout?: typeof clearTimeout,
 * }} env
 */
export function createSearchEngine(env) {
  const { index, indexedDB } = env;
  const setTimer = env.setTimeout ?? globalThis.setTimeout;
  const clearTimer = env.clearTimeout ?? globalThis.clearTimeout;
  const Channel =
    'BroadcastChannel' in env
      ? env.BroadcastChannel
      : globalThis.BroadcastChannel;
  /** @type {Map<string, StoreSlot>} */
  const slots = new Map();
  /** @type {Map<string, Promise<void>>} */
  const teardowns = new Map();
  let nextSlot = 0;
  let latest = 0;
  /** @type {Promise<IDBDatabase> | null} */
  let cache = null;
  /** Snapshot writes and deletes run one at a time, in call order. */
  let cacheWrites = Promise.resolve();

  const openCache = () => {
    cache ??= openSearchCache(indexedDB).then(
      db => {
        db.onversionchange = () => {
          db.close();
          cache = null;
        };
        return db;
      },
      error => {
        cache = null;
        throw error;
      }
    );
    return cache;
  };

  /**
   * @template T
   * @param {() => Promise<T>} write
   * @returns {Promise<T>}
   */
  const queueCacheWrite = write => {
    const run = cacheWrites.then(write);
    cacheWrites = run.then(
      () => {},
      () => {}
    );
    return run;
  };

  /**
   * Stops a search that a newer search replaced, or whose store was
   * forgotten.
   *
   * @param {number} id
   * @param {StoreSlot} [slot]
   */
  const check = (id, slot) => {
    if (id !== latest || slot?.gone) throw new SearchCancelled();
  };

  /** @param {StoreSlot} slot */
  const detach = slot => {
    slot.gone = true;
    if (slots.get(slot.dbName) === slot) slots.delete(slot.dbName);
    clearTimer(slot.snapshotTimer);
    slot.snapshotTimer = undefined;
    slot.channel?.close();
    slot.channel = null;
  };

  /** @param {StoreSlot} slot */
  const touch = slot => {
    if (slots.get(slot.dbName) !== slot) return;
    slots.delete(slot.dbName);
    slots.set(slot.dbName, slot);
  };

  /** @param {StoreSlot} slot */
  const isSlotActive = slot => {
    for (const id of slot.activeSearches) {
      if (id >= latest) return true;
    }
    return false;
  };

  /**
   * @param {StoreSlot} slot
   * @param {boolean} forgotten
   */
  const startTeardown = (slot, forgotten) => {
    if (forgotten) slot.forgotten = true;
    detach(slot);
    const run = (async () => {
      const [opened] = await Promise.allSettled([slot.ready, slot.reconciling]);
      if (opened.status === 'fulfilled' && opened.value && !slot.closed) {
        if (!slot.forgotten) {
          try {
            await writeSnapshot(slot, true);
          } catch (error) {
            console.warn('The block search could not keep its index', error);
          }
        }
        if (!slot.closed) {
          slot.closed = true;
          index.close(slot.key);
        }
      }
    })().finally(() => {
      if (teardowns.get(slot.dbName) === run) {
        teardowns.delete(slot.dbName);
      }
    });
    teardowns.set(slot.dbName, run);
    return run;
  };

  /**
   * Opens the index of the slot from its cached snapshot, or empty.
   *
   * @param {StoreSlot} slot
   * @param {Array<Promise<void>>} evictions
   */
  const openIndex = async (slot, evictions) => {
    const prior = teardowns.get(slot.dbName);
    if (evictions.length) {
      await Promise.allSettled(evictions);
    }
    if (prior) await prior.catch(() => {});
    if (slot.gone) return false;
    await cacheWrites;
    if (slot.gone) return false;
    let snapshot = null;
    try {
      const db = await openCache();
      const tx = db.transaction(SEARCH_CACHE_STORE, 'readonly');
      const record = await settled(
        tx.objectStore(SEARCH_CACHE_STORE).get(slot.dbName)
      );
      snapshot = record?.bytes instanceof Uint8Array ? record.bytes : null;
    } catch {
      // Without the cache the index starts empty.
    }
    if (slot.gone) return false;
    try {
      index.open(slot.key, slot.workspaceId, snapshot);
      return true;
    } catch (error) {
      detach(slot);
      throw error;
    }
  };

  /**
   * @param {string} dbName
   * @param {string} workspaceId
   */
  const slotOf = (dbName, workspaceId) => {
    const current = slots.get(dbName);
    if (current) {
      touch(current);
      return current;
    }
    /** @type {Array<Promise<void>>} */
    const evictions = [];
    for (const candidate of slots.values()) {
      if (slots.size < MAX_LIVE_SLOTS) break;
      if (isSlotActive(candidate)) continue;
      evictions.push(startTeardown(candidate, false));
    }
    /** @type {StoreSlot} */
    const slot = {
      key: `${++nextSlot}:${dbName}`,
      dbName,
      workspaceId,
      ready: Promise.resolve(false),
      channel: null,
      dirty: true,
      reconciling: null,
      snapshotTimer: undefined,
      activeSearches: new Set(),
      idleWaiters: [],
      gone: false,
      forgotten: false,
      closed: false,
    };
    if (typeof Channel === 'function') {
      slot.channel = new Channel(`idb:${dbName}`);
      slot.channel.addEventListener('message', () => {
        slot.dirty = true;
      });
    }
    slot.ready = openIndex(slot, evictions);
    slots.set(dbName, slot);
    return slot;
  };

  /**
   * Opens the store at its schema version without creating or upgrading it.
   * Resolves `null` when the store does not exist. The connection closes at
   * once on `versionchange`.
   *
   * @param {StoreSlot} slot
   * @returns {Promise<IDBDatabase | null>}
   */
  const openStore = slot =>
    new Promise((resolve, reject) => {
      const request = indexedDB.open(slot.dbName, STORE_VERSION);
      let missing = false;
      request.onupgradeneeded = () => {
        missing = true;
        request.transaction?.abort();
      };
      request.onsuccess = () => {
        const db = request.result;
        db.onversionchange = () => {
          db.close();
          slot.dirty = true;
        };
        resolve(db);
      };
      request.onerror = () => {
        if (missing) resolve(null);
        else reject(request.error);
      };
      request.onblocked = () => reject(new Error(`${slot.dbName} is blocked`));
    });

  /** @param {string} dbName */
  const deleteSnapshot = dbName =>
    queueCacheWrite(async () =>
      deleteSearchSnapshot(await openCache(), dbName)
    );

  /**
   * @param {StoreSlot} slot
   * @param {boolean} [closing]
   */
  const writeSnapshot = (slot, closing = false) =>
    queueCacheWrite(async () => {
      if (slot.forgotten || (!closing && slot.gone)) return;
      const checkpoint = index.checkpoint(slot.key);
      if (!checkpoint) return;
      const db = await openCache();
      if (slot.forgotten || (!closing && slot.gone)) return;
      const tx = db.transaction(SEARCH_CACHE_STORE, 'readwrite');
      tx.objectStore(SEARCH_CACHE_STORE).put({
        key: slot.dbName,
        bytes: checkpoint.bytes,
      });
      tx.commit?.();
      await new Promise((resolve, reject) => {
        tx.oncomplete = resolve;
        tx.onabort = () => reject(tx.error);
      });
      if (!slot.forgotten && (closing || !slot.gone)) {
        index.persisted(slot.key, checkpoint.sequence);
      }
    });

  /** @param {StoreSlot} slot */
  const scheduleSnapshot = slot => {
    clearTimer(slot.snapshotTimer);
    slot.snapshotTimer = setTimer(() => {
      slot.snapshotTimer = undefined;
      void writeSnapshot(slot).catch(error =>
        console.warn('The block search could not keep its index', error)
      );
    }, SNAPSHOT_DELAY_MS);
  };

  /**
   * Makes the index equal to the store. Holds a read-only connection only
   * while it runs. Resolves `false` when the store does not exist.
   *
   * @param {StoreSlot} slot
   * @param {number} id
   */
  const reconcile = async (slot, id) => {
    // A change that arrives while this runs marks the store again.
    slot.dirty = false;
    /** @type {IDBDatabase | null} */
    let db = null;
    try {
      db = await openStore(slot);
      check(id, slot);
      if (!db) {
        // The store is gone: keep nothing of it. The index is open, and this
        // is the reconciliation that `forget` would wait for.
        slot.forgotten = true;
        detach(slot);
        if (!slot.closed) {
          slot.closed = true;
          index.close(slot.key);
        }
        await deleteSnapshot(slot.dbName).catch(() => {});
        return false;
      }
      const clockTx = db.transaction('clocks', 'readonly');
      const records = await settled(clockTx.objectStore('clocks').getAll());
      check(id, slot);
      /** @type {Map<string, number>} */
      const clocks = new Map();
      for (const { docId, timestamp } of records) {
        const ms = timeOf(timestamp);
        if (typeof docId === 'string' && Number.isFinite(ms)) {
          clocks.set(docId, ms);
        }
      }
      let changes = 0;
      let plan = index.plan(slot.key, clocks);
      if ('root' in plan) {
        const frames = await readDocFrames(db, [slot.workspaceId]);
        check(id, slot);
        index.root(slot.key, plan.root, frames.get(slot.workspaceId) ?? []);
        plan = index.plan(slot.key, clocks);
        if ('root' in plan) throw new Error('The root document did not apply');
      }
      changes += plan.removed;
      for (let at = 0; at < plan.changed.length; at += PAGE_BATCH) {
        const batch = plan.changed.slice(at, at + PAGE_BATCH);
        const frames = await readDocFrames(
          db,
          batch.map(([docId]) => docId)
        );
        check(id, slot);
        for (const [docId, stamp] of batch) {
          index.index(slot.key, docId, stamp, frames.get(docId) ?? []);
          changes += 1;
        }
        if (at + PAGE_BATCH < plan.changed.length) {
          await new Promise(resolve => setTimer(resolve, 0));
          check(id, slot);
        }
      }
      if (changes) scheduleSnapshot(slot);
      return true;
    } catch (error) {
      slot.dirty = true;
      throw error;
    } finally {
      db?.close();
    }
  };

  /**
   * Releases an inactive slot of store `dbName` from memory after persisting
   * any pending snapshot, keeping the IndexedDB snapshot intact.
   *
   * @param {string} dbName
   */
  const release = async dbName => {
    const slot = slots.get(dbName);
    if (slot) {
      while (slots.get(dbName) === slot && isSlotActive(slot)) {
        await new Promise(resolve => slot.idleWaiters.push(resolve));
      }
      if (slots.get(dbName) === slot) {
        await startTeardown(slot, false);
        return;
      }
    }
    const pending = teardowns.get(dbName);
    if (pending) await pending;
  };

  /**
   * Drops the index of store `dbName` and deletes its snapshot. Resolves once
   * the snapshot is deleted.
   *
   * @param {string} dbName
   */
  const forget = async dbName => {
    const slot = slots.get(dbName);
    if (slot) {
      await startTeardown(slot, true);
    } else {
      const pending = teardowns.get(dbName);
      if (pending) await pending;
    }
    await deleteSnapshot(dbName);
  };

  return {
    /**
     * Searches the blocks of store `dbName`. Rejects with `SearchCancelled`
     * when a search with a larger `id` starts first, and answers no hits when
     * the store is forgotten. `changed` marks the store changed, for writes
     * whose channel message can arrive after this search.
     *
     * @param {number} id
     * @param {string} dbName
     * @param {string} workspaceId
     * @param {string} query
     * @param {boolean} [changed]
     */
    async search(id, dbName, workspaceId, query, changed = false) {
      latest = Math.max(latest, id);
      check(id);
      const slot = slotOf(dbName, workspaceId);
      slot.activeSearches.add(id);
      // Without a change channel, read the clocks before each search.
      if (changed || !slot.channel) slot.dirty = true;
      try {
        if (!(await slot.ready)) return [];
        check(id, slot);
        // Wait for the reconciliation that runs, which this search stops at
        // its next step, and then reconcile at most once, so that a store
        // that keeps changing never holds a search back.
        if (slot.reconciling) {
          await slot.reconciling.catch(() => {});
          check(id, slot);
        }
        if (slot.dirty) {
          const run = reconcile(slot, id);
          slot.reconciling = run;
          try {
            if (!(await run)) return [];
          } finally {
            if (slot.reconciling === run) slot.reconciling = null;
          }
          check(id, slot);
        }
        return index.search(slot.key, query);
      } catch (error) {
        // A forgotten store has nothing to find.
        if (slot.gone) return [];
        throw error;
      } finally {
        slot.activeSearches.delete(id);
        if (slot.idleWaiters.length && !isSlotActive(slot)) {
          const waiters = slot.idleWaiters.splice(0);
          for (const resolve of waiters) resolve();
        }
      }
    },
    release,
    forget,
    /** Closes every connection. For tests. */
    async close() {
      for (const slot of slots.values()) {
        slot.forgotten = true;
        detach(slot);
      }
      await Promise.allSettled(teardowns.values());
      await cacheWrites;
      (await cache)?.close();
    },
  };
}

/**
 * Instantiates `search-worker.wasm`.
 *
 * @param {string} wasmUrl
 */
async function loadIndexPort(wasmUrl) {
  const response = await globalThis.fetch(wasmUrl);
  if (!response.ok) {
    throw new Error(`Failed to fetch ${wasmUrl}: HTTP ${response.status}`);
  }
  const module = await WebAssembly.compile(await response.arrayBuffer());
  const instance = await WebAssembly.instantiate(
    module,
    buildStubImports(module)
  );
  return createWasmIndexPort(
    bindWorkerAbi(
      /** @type {Record<string, unknown>} */ (
        /** @type {unknown} */ (instance.exports)
      ),
      'Search worker'
    )
  );
}

/**
 * Answers the messages of `search-client.js`.
 *
 * @param {DedicatedWorkerGlobalScope} scope
 */
export function serveSearchWorker(scope) {
  /** @type {Promise<ReturnType<typeof createSearchEngine>> | null} */
  let engine = null;
  scope.onmessage = ({ data }) => {
    if (data?.type === 'init') {
      engine ??= loadIndexPort(data.wasm).then(index =>
        createSearchEngine({ index, indexedDB: scope.indexedDB })
      );
      engine.catch(error =>
        scope.postMessage({
          type: 'failed',
          message: String(error?.message ?? error),
        })
      );
      return;
    }
    if (!engine) return;
    if (data?.type === 'search') {
      const { id, dbName, workspaceId, query, changed } = data;
      engine
        .then(search => search.search(id, dbName, workspaceId, query, changed))
        .then(
          hits => scope.postMessage({ type: 'hits', id, hits }),
          error =>
            scope.postMessage({
              type: 'error',
              id,
              message: String(error?.message ?? error),
            })
        );
    } else if (data?.type === 'release') {
      const { dbName } = data;
      void engine.then(search => search.release(dbName)).catch(() => {});
    } else if (data?.type === 'forget') {
      const { id, dbName } = data;
      engine
        .then(search => search.forget(dbName))
        .then(
          () => scope.postMessage({ type: 'forgotten', id }),
          error =>
            scope.postMessage({
              type: 'forgotten',
              id,
              message: String(error?.message ?? error),
            })
        );
    }
  };
}

if (
  typeof globalThis.WorkerGlobalScope === 'function' &&
  globalThis instanceof globalThis.WorkerGlobalScope
) {
  serveSearchWorker(
    /** @type {DedicatedWorkerGlobalScope} */ (
      /** @type {unknown} */ (globalThis)
    )
  );
}

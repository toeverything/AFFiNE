import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createDesktopCloud } from '../desktop/cloud.js';
import {
  createSearchClient,
  SEARCH_CACHE_DB,
  SEARCH_CACHE_STORE,
  WORKER_RETRY_BASE_MS,
  WORKER_RETRY_MAX_MS,
} from '../desktop/search-client.js';
import {
  createSearchEngine,
  MAX_LIVE_SLOTS,
  PAGE_BATCH,
  SearchCancelled,
  STORE_VERSION,
} from '../desktop/search-worker.js';
import { createDesktopSearch } from '../desktop/start.js';
import {
  formatIdbName,
  IDB_SCHEMA_VERSION,
  upgradeIdbSchema,
} from '../src/idb-storage.js';
import { createBroadcastBus, createMemoryIdbFactory } from './memory-idb.mjs';

const WORKSPACE = 'ws';
const STORE = `local:workspace:${WORKSPACE}`;
const encoder = new TextEncoder();
const decoder = new TextDecoder();

/**
 * A block index with the plan rules of `search-worker.wasm`: a root frame is
 * the JSON list of the pages, a page frame is its text, and a page is one
 * block `p`.
 */
function createFakeIndex() {
  /** @type {Map<string, { workspaceId: string, rootStamp: number | null, pages: string[] | null, docs: Map<string, { stamp: number, text: string }>, sequence: number, persisted: number }>} */
  const indexes = new Map();
  const calls = { open: [], plan: 0, indexed: [], closed: [], maxLive: 0 };
  const get = key => {
    const index = indexes.get(key);
    if (!index) throw new Error(`no open index for ${key}`);
    return index;
  };
  return {
    calls,
    get liveCount() {
      return indexes.size;
    },
    open(key, workspaceId, snapshot) {
      calls.open.push({ key, snapshot });
      const docs = snapshot
        ? new Map(JSON.parse(decoder.decode(snapshot)))
        : new Map();
      indexes.set(key, {
        workspaceId,
        rootStamp: null,
        pages: null,
        docs,
        sequence: 0,
        persisted: 0,
      });
      calls.maxLive = Math.max(calls.maxLive, indexes.size);
      return Boolean(snapshot);
    },
    root(key, stamp, frames) {
      const index = get(key);
      index.rootStamp = stamp;
      index.pages = frames.length
        ? JSON.parse(decoder.decode(frames.at(-1)))
        : null;
    },
    plan(key, clocks) {
      calls.plan += 1;
      const index = get(key);
      const stampOf = id => clocks.get(id) ?? -1;
      if (index.rootStamp !== stampOf(index.workspaceId)) {
        return { root: stampOf(index.workspaceId) };
      }
      let removed = 0;
      for (const id of index.docs.keys()) {
        if (index.pages && !index.pages.includes(id)) {
          index.docs.delete(id);
          index.sequence += 1;
          removed += 1;
        }
      }
      const changed = (index.pages ?? [...index.docs.keys()])
        .map(id => [id, stampOf(id)])
        .filter(([id, stamp]) => index.docs.get(id)?.stamp !== stamp);
      return { removed, changed };
    },
    index(key, docId, stamp, frames) {
      calls.indexed.push(docId);
      const index = get(key);
      index.docs.set(docId, {
        stamp,
        text: frames.map(frame => decoder.decode(frame)).join(''),
      });
      index.sequence += 1;
    },
    search(key, query) {
      return [...get(key).docs]
        .filter(([, { text }]) => text.includes(query))
        .map(([docId]) => ({
          docId,
          blockId: 'p',
          snippet: [{ text: query, matched: true }],
        }));
    },
    checkpoint(key) {
      const index = get(key);
      if (index.sequence === index.persisted) return null;
      return {
        sequence: BigInt(index.sequence),
        bytes: encoder.encode(JSON.stringify([...index.docs])),
      };
    },
    persisted(key, sequence) {
      get(key).persisted = Number(sequence);
    },
    close(key) {
      calls.closed.push(key);
      indexes.delete(key);
    },
  };
}

/** Timers: a zero delay runs in a microtask, a longer delay waits for `fire`. */
function createTimers() {
  let yields = 0;
  /** @type {Map<number, () => void>} */
  const waiting = new Map();
  let next = 0;
  return {
    setTimeout(fn, ms) {
      if (!ms) {
        yields += 1;
        queueMicrotask(fn);
        return 0;
      }
      next += 1;
      waiting.set(next, fn);
      return next;
    },
    clearTimeout(id) {
      waiting.delete(id);
    },
    fire() {
      const due = [...waiting.values()];
      waiting.clear();
      for (const fn of due) fn();
    },
    get pending() {
      return waiting.size;
    },
    get yields() {
      return yields;
    },
  };
}

/**
 * A memory IndexedDB that records every connection, so a test can send
 * `versionchange` and see the close.
 */
function createFactory() {
  const factory = createMemoryIdbFactory();
  /** @type {Array<{ name: string, db: any, closed: boolean }>} */
  const connections = [];
  const open = factory.open.bind(factory);
  factory.open = (name, version) => {
    const request = open(name, version);
    let handler = null;
    Object.defineProperty(request, 'onsuccess', {
      get: () => event => {
        const db = request.result;
        const connection = { name, db, closed: false };
        db.close = () => {
          connection.closed = true;
        };
        connections.push(connection);
        handler?.(event);
      },
      set: fn => {
        handler = fn;
      },
    });
    return request;
  };
  return { factory, connections };
}

/** Writes documents into a v3 workspace store as nbstore does. */
async function writeDocs(factory, dbName, docs) {
  const request = factory.open(dbName, 3);
  request.onupgradeneeded = event =>
    upgradeIdbSchema(request.result, event.oldVersion);
  const db = await new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  const tx = db.transaction(['snapshots', 'updates', 'clocks'], 'readwrite');
  for (const [docId, { ms, snapshot, updates = [] }] of Object.entries(docs)) {
    tx.objectStore('clocks').put({ docId, timestamp: new Date(ms) });
    if (snapshot !== undefined) {
      tx.objectStore('snapshots').put({
        docId,
        bin: encoder.encode(snapshot),
        updatedAt: new Date(ms),
        createdAt: new Date(ms),
      });
    }
    updates.forEach((text, at) =>
      tx.objectStore('updates').put({
        docId,
        bin: encoder.encode(text),
        createdAt: new Date(ms - updates.length + at + 1),
      })
    );
  }
  tx.commit();
  await new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = () => reject(tx.error);
  });
  db.close();
}

function setup() {
  const { factory, connections } = createFactory();
  const BroadcastChannel = createBroadcastBus();
  const timers = createTimers();
  const index = createFakeIndex();
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel,
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  return { factory, connections, BroadcastChannel, timers, index, engine };
}

const flush = () => new Promise(resolve => setTimeout(resolve, 0));

async function snapshotOf(factory, dbName) {
  const names = await factory.databases();
  if (!names.some(({ name }) => name === SEARCH_CACHE_DB)) return undefined;
  const records = factory
    .getMeta(SEARCH_CACHE_DB)
    .stores.get(SEARCH_CACHE_STORE).records;
  return [...records.values()].find(({ key }) => key === dbName)?.value;
}

void test('the search worker reads only the pages whose clock changed after a store change', async () => {
  const { factory, BroadcastChannel, index, engine } = setup();
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(['a', 'b']) },
    a: { ms: 20, snapshot: 'alpha ', updates: ['observatory'] },
    b: { ms: 30, snapshot: 'beta harbor' },
  });

  const hits = await engine.search(1, STORE, WORKSPACE, 'observatory');
  assert.deepEqual(
    hits.map(hit => hit.docId),
    ['a']
  );
  assert.deepEqual(index.calls.indexed, ['a', 'b']);

  // No change message: the next search plans nothing and reads nothing.
  const plans = index.calls.plan;
  assert.deepEqual(
    (await engine.search(2, STORE, WORKSPACE, 'harbor')).map(hit => hit.docId),
    ['b']
  );
  assert.equal(index.calls.plan, plans);

  for (const [message, docs, query, reread, found] of [
    [
      { type: 'changes', docsUpdated: ['b'] },
      { b: { ms: 40, snapshot: 'beta lantern' } },
      'lantern',
      ['b'],
      ['b'],
    ],
    [
      { type: 'changes', docsUpdated: [WORKSPACE] },
      { [WORKSPACE]: { ms: 50, snapshot: JSON.stringify(['b']) } },
      'observatory',
      [],
      [],
    ],
  ]) {
    await writeDocs(factory, STORE, docs);
    new BroadcastChannel(`idb:${STORE}`).postMessage(message);
    index.calls.indexed.length = 0;
    const result = await engine.search(3, STORE, WORKSPACE, query);
    assert.deepEqual(index.calls.indexed, reread);
    assert.deepEqual(
      result.map(hit => hit.docId),
      found
    );
  }
  await engine.close();
});

void test('the search worker gives the event loop a turn between page batches', async () => {
  const { factory, timers, index, engine } = setup();
  const pages = Array.from({ length: PAGE_BATCH * 2 + 1 }, (_, at) => `p${at}`);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(pages) },
    ...Object.fromEntries(
      pages.map((id, at) => [id, { ms: 20 + at, snapshot: `page ${id}` }])
    ),
  });
  await engine.search(1, STORE, WORKSPACE, 'page');
  assert.equal(index.calls.indexed.length, pages.length);
  assert.equal(timers.yields, 2);
  await engine.close();
});

void test('a newer search stops an older one and the store is read again later', async () => {
  const { factory, index, engine } = setup();
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(['a']) },
    a: { ms: 20, snapshot: 'alpha' },
  });
  const older = engine.search(1, STORE, WORKSPACE, 'alpha');
  const newer = engine.search(2, STORE, WORKSPACE, 'alpha');
  await assert.rejects(older, SearchCancelled);
  assert.deepEqual(
    (await newer).map(hit => hit.docId),
    ['a']
  );
  // A request ID that is not the largest is stale at once.
  await assert.rejects(
    engine.search(1, STORE, WORKSPACE, 'alpha'),
    SearchCancelled
  );
  assert.deepEqual(index.calls.indexed, ['a']);
  await engine.close();
});

void test('a newer search during a reconciliation finishes the reconciliation', async () => {
  const { factory } = createFactory();
  const index = createFakeIndex();
  /** @type {Array<() => void>} */
  const held = [];
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel: createBroadcastBus(),
    // Hold the turn between page batches until the test releases it.
    setTimeout: (fn, ms) => (ms ? 0 : held.push(fn)),
    clearTimeout: () => {},
  });
  const pages = Array.from({ length: PAGE_BATCH + 1 }, (_, at) => `p${at}`);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(pages) },
    ...Object.fromEntries(
      pages.map((id, at) => [id, { ms: 20 + at, snapshot: `page ${id}` }])
    ),
  });
  const older = engine.search(1, STORE, WORKSPACE, `page p${PAGE_BATCH}`);
  while (!held.length) await flush();
  assert.equal(index.calls.indexed.length, PAGE_BATCH);
  const newer = engine.search(2, STORE, WORKSPACE, `page p${PAGE_BATCH}`);
  held.shift()();
  await assert.rejects(older, SearchCancelled);
  assert.deepEqual(
    (await newer).map(hit => hit.docId),
    [`p${PAGE_BATCH}`],
    'the newer search reads the pages that the older one left'
  );
  assert.equal(index.calls.indexed.length, pages.length);
  await engine.close();
});

void test('forgetting a store during a search answers no hits', async () => {
  const { factory } = createFactory();
  const index = createFakeIndex();
  /** @type {Array<() => void>} */
  const held = [];
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel: createBroadcastBus(),
    setTimeout: (fn, ms) => (ms ? 0 : held.push(fn)),
    clearTimeout: () => {},
  });
  const pages = Array.from({ length: PAGE_BATCH + 1 }, (_, at) => `p${at}`);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(pages) },
    ...Object.fromEntries(
      pages.map((id, at) => [id, { ms: 20 + at, snapshot: `page ${id}` }])
    ),
  });
  // While the snapshot loads.
  const loading = engine.search(1, STORE, WORKSPACE, 'page');
  const forgotLoading = engine.forget(STORE);
  assert.deepEqual(await loading, []);
  await forgotLoading;
  // Between two page batches.
  const reading = engine.search(2, STORE, WORKSPACE, 'page');
  while (!held.length) await flush();
  // The forget waits for the reconciliation, which stops at its next step.
  const forgotReading = engine.forget(STORE);
  held.shift()();
  await forgotReading;
  assert.deepEqual(await reading, []);
  await flush();
  // The first search forgot its store before the index opened. The second
  // closed the index that it opened.
  assert.equal(index.calls.open.length, 1);
  assert.deepEqual(index.calls.closed, [index.calls.open[0].key]);
  // A search right after the forget opens a new index and finds the pages.
  let done = false;
  const searching = engine
    .search(3, STORE, WORKSPACE, 'page p0')
    .finally(() => (done = true));
  while (!done) {
    held.shift()?.();
    await flush();
  }
  const again = await searching;
  assert.deepEqual(
    again.map(hit => hit.docId),
    ['p0']
  );
  assert.notEqual(index.calls.open[1].key, index.calls.open[0].key);
  await engine.close();
});

void test('the search worker starts from the cached snapshot and forgets a deleted store', async () => {
  const first = setup();
  const { factory } = first;
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(['a']) },
    a: { ms: 20, snapshot: 'alpha' },
  });
  await first.engine.search(1, STORE, WORKSPACE, 'alpha');
  assert.equal(first.timers.pending, 1, 'one snapshot write waits');
  first.timers.fire();
  await flush();
  assert.ok(await snapshotOf(factory, STORE));
  await first.engine.close();

  // A new worker of the same origin loads the snapshot and reads no page.
  const timers = createTimers();
  const index = createFakeIndex();
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel: createBroadcastBus(),
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  const hits = await engine.search(1, STORE, WORKSPACE, 'alpha');
  assert.deepEqual(
    hits.map(hit => hit.docId),
    ['a']
  );
  assert.ok(index.calls.open[0].snapshot instanceof Uint8Array);
  assert.deepEqual(index.calls.indexed, []);
  assert.equal(timers.pending, 0, 'an unchanged index writes no snapshot');

  await engine.forget(STORE);
  assert.equal(await snapshotOf(factory, STORE), undefined);
  assert.deepEqual(index.calls.closed, [index.calls.open[0].key]);
  await engine.close();
});

void test('the search worker holds a store only while it reads it and never creates one', async () => {
  const { factory, connections, index, engine } = setup();
  assert.equal(STORE_VERSION, IDB_SCHEMA_VERSION);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(['a']) },
    a: { ms: 20, snapshot: 'alpha' },
  });
  await engine.search(1, STORE, WORKSPACE, 'alpha');
  const reads = connections.filter(({ name }) => name === STORE);
  assert.ok(reads.length > 0);
  assert.ok(
    reads.every(({ closed }) => closed),
    'no store connection stays open between searches'
  );

  // A `versionchange` while the store is open closes it and marks it changed.
  const plans = index.calls.plan;
  reads.at(-1).db.onversionchange();
  await engine.search(2, STORE, WORKSPACE, 'alpha');
  assert.ok(index.calls.plan > plans);

  // A store that does not exist stays absent, and the search finds nothing.
  const missing = 'local:workspace:missing';
  assert.deepEqual(await engine.search(3, missing, 'missing', 'alpha'), []);
  const names = (await factory.databases()).map(({ name }) => name);
  assert.ok(!names.includes(missing));
  await engine.close();
});

void test('a store that keeps changing never holds a search back', async () => {
  const { factory } = createFactory();
  const BroadcastChannel = createBroadcastBus();
  const index = createFakeIndex();
  /** @type {Array<() => void>} */
  const held = [];
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel,
    setTimeout: (fn, ms) => (ms ? 0 : held.push(fn)),
    clearTimeout: () => {},
  });
  const pages = Array.from({ length: PAGE_BATCH + 1 }, (_, at) => `p${at}`);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(pages) },
    ...Object.fromEntries(
      pages.map((id, at) => [id, { ms: 20 + at, snapshot: `page ${id}` }])
    ),
  });
  const searching = engine.search(1, STORE, WORKSPACE, 'page p0');
  while (!held.length) await flush();
  // A change arrives during the reconciliation.
  new BroadcastChannel(`idb:${STORE}`).postMessage({ type: 'changes' });
  held.shift()();
  assert.deepEqual(
    (await searching).map(hit => hit.docId),
    ['p0']
  );
  // The next search reads the clocks again.
  const plans = index.calls.plan;
  await engine.search(2, STORE, WORKSPACE, 'page p0');
  assert.equal(index.calls.plan, plans + 1);
  // Without a channel, each search reads the clocks.
  const unwatchedIndex = createFakeIndex();
  const unwatched = createSearchEngine({
    index: unwatchedIndex,
    indexedDB: factory,
    BroadcastChannel: undefined,
    setTimeout: (fn, ms) => (ms ? 0 : queueMicrotask(fn)),
    clearTimeout: () => {},
  });
  for (const id of [1, 2]) await unwatched.search(id, STORE, WORKSPACE, 'page');
  // The first search plans twice, for the root document and for the pages.
  assert.equal(unwatchedIndex.calls.plan, 3, 'the second search plans again');
  await unwatched.close();
  await engine.close();
});

/** A worker double that answers like `search-worker.js`. */
function createWorkerDouble(answer) {
  const created = [];
  class FakeWorker {
    constructor(url, options) {
      this.url = url;
      this.options = options;
      this.messages = [];
      this.terminated = false;
      created.push(this);
    }
    postMessage(message) {
      this.messages.push(message);
      queueMicrotask(() => answer(this, message));
    }
    terminate() {
      this.terminated = true;
    }
  }
  return { FakeWorker, created };
}

void test('the search client starts its worker at the first search and falls back to titles', async () => {
  const replies = [];
  const { FakeWorker, created } = createWorkerDouble((worker, message) => {
    if (message.type === 'search') replies.push({ worker, message });
  });
  const client = createSearchClient(
    { Worker: FakeWorker, location: { href: 'https://app.example/desktop/' } },
    {
      script: '/desktop/search-worker.js',
      wasm: '/assets/search-worker.0123456789ab.wasm',
    }
  );
  assert.equal(created.length, 0, 'nothing starts before a search');

  const older = client.searchBlocks(STORE, WORKSPACE, 'al');
  const newer = client.searchBlocks(STORE, WORKSPACE, 'alpha');
  await assert.rejects(older, /newer search/);
  const [worker] = created;
  assert.equal(created.length, 1);
  assert.equal(worker.url, 'https://app.example/desktop/search-worker.js');
  assert.deepEqual(worker.options, { type: 'module', name: 'affine-search' });
  assert.deepEqual(worker.messages[0], {
    type: 'init',
    wasm: 'https://app.example/assets/search-worker.0123456789ab.wasm',
  });
  await flush();
  const hit = { docId: 'a', blockId: 'p', snippet: [] };
  const last = replies.at(-1).message;
  assert.equal(last.query, 'alpha');
  worker.onmessage({ data: { type: 'hits', id: last.id, hits: [hit] } });
  assert.deepEqual(await newer, [hit]);

  // A worker that cannot load its module turns the block search off.
  const waiting = client.searchBlocks(STORE, WORKSPACE, 'beta');
  worker.onmessage({ data: { type: 'failed', message: 'no wasm' } });
  await assert.rejects(waiting, /no wasm/);
  assert.ok(worker.terminated);
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'beta'), /off/);
  assert.equal(created.length, 1);

  const noWorkers = createSearchClient({});
  await assert.rejects(noWorkers.searchBlocks(STORE, WORKSPACE, 'a'), /off/);
});

void test('the search client recovers after a bounded cooldown from transient worker failures', async () => {
  for (const triggerFailure of [
    worker =>
      worker.onmessage({
        data: { type: 'failed', message: 'HTTP 503' },
      }),
    worker => worker.onerror({ message: 'worker crashed' }),
    worker => worker.onmessageerror(),
  ]) {
    let clock = 1000;
    const { FakeWorker, created } = createWorkerDouble((worker, message) => {
      if (message.type !== 'search') return;
      if (created.length === 1) {
        triggerFailure(worker);
        return;
      }
      worker.onmessage({
        data: {
          type: 'hits',
          id: message.id,
          hits: [{ docId: 'a', blockId: 'p', snippet: [] }],
        },
      });
    });
    const client = createSearchClient({
      Worker: FakeWorker,
      now: () => clock,
    });

    await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'alpha'));
    assert.equal(created.length, 1);
    assert.ok(created[0].terminated);

    // During cooldown, searches fail immediately without spawning a worker.
    clock += WORKER_RETRY_BASE_MS - 1;
    await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'alpha'), /off/);
    assert.equal(created.length, 1);

    // Once cooldown expires, the client respawns the worker and recovers.
    clock += 1;
    const hits = await client.searchBlocks(STORE, WORKSPACE, 'alpha');
    assert.equal(created.length, 2);
    assert.deepEqual(
      hits.map(hit => hit.docId),
      ['a']
    );
  }

  // Repeated transient failures double the cooldown up to WORKER_RETRY_MAX_MS.
  let clock = 0;
  let shouldFail = true;
  const { FakeWorker, created } = createWorkerDouble((worker, message) => {
    if (message.type !== 'search') return;
    if (shouldFail) {
      worker.onmessage({ data: { type: 'failed', message: 'HTTP 502' } });
      return;
    }
    worker.onmessage({ data: { type: 'hits', id: message.id, hits: [] } });
  });
  const client = createSearchClient({ Worker: FakeWorker, now: () => clock });
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /502/);
  clock += WORKER_RETRY_BASE_MS;
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /502/);
  assert.equal(created.length, 2);

  // Second failure requires 2 * WORKER_RETRY_BASE_MS.
  clock += WORKER_RETRY_BASE_MS;
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /off/);
  assert.equal(created.length, 2);
  clock += WORKER_RETRY_BASE_MS;
  shouldFail = false;
  await client.searchBlocks(STORE, WORKSPACE, 'a');
  assert.equal(created.length, 3);

  // After a successful search, cooldown resets back to WORKER_RETRY_BASE_MS.
  shouldFail = true;
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /502/);
  clock += WORKER_RETRY_BASE_MS - 1;
  await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /off/);
  clock += 1;
  shouldFail = false;
  await client.searchBlocks(STORE, WORKSPACE, 'a');
  assert.equal(created.length, 4);

  // Cap check: even after many failures, delay never exceeds WORKER_RETRY_MAX_MS.
  shouldFail = true;
  for (let i = 0; i < 6; i += 1) {
    await assert.rejects(client.searchBlocks(STORE, WORKSPACE, 'a'), /502/);
    clock += WORKER_RETRY_MAX_MS;
  }
  shouldFail = false;
  await client.searchBlocks(STORE, WORKSPACE, 'a');
  assert.equal(created.length, 10);

  // Missing Worker stays permanently off regardless of elapsed time.
  let noWorkerClock = 0;
  const noWorkers = createSearchClient({ now: () => noWorkerClock });
  await assert.rejects(noWorkers.searchBlocks(STORE, WORKSPACE, 'a'), /off/);
  noWorkerClock += WORKER_RETRY_MAX_MS * 10;
  await assert.rejects(noWorkers.searchBlocks(STORE, WORKSPACE, 'a'), /off/);
});

void test('the search engine caps live slots at MAX_LIVE_SLOTS, evicts LRU with snapshot preservation, and rehydrates seamlessly', async () => {
  assert.equal(MAX_LIVE_SLOTS, 2);
  const { factory, BroadcastChannel, index, engine } = setup();
  const workspaces = ['ws1', 'ws2', 'ws3', 'ws4', 'ws5', 'ws6'];
  const storeOf = ws => `local:workspace:${ws}`;

  for (const ws of workspaces) {
    await writeDocs(factory, storeOf(ws), {
      [ws]: { ms: 10, snapshot: JSON.stringify([`doc-${ws}`]) },
      [`doc-${ws}`]: { ms: 20, snapshot: `beacon ${ws} shared` },
    });
  }

  let reqId = 0;
  for (const ws of workspaces) {
    const hits = await engine.search(++reqId, storeOf(ws), ws, `beacon ${ws}`);
    assert.deepEqual(
      hits.map(hit => hit.docId),
      [`doc-${ws}`]
    );
    assert.ok(index.calls.maxLive <= MAX_LIVE_SLOTS);
    assert.ok(index.liveCount <= MAX_LIVE_SLOTS);
  }
  assert.equal(index.liveCount, 2);
  assert.equal(index.calls.closed.length, 4);
  for (const evicted of workspaces.slice(0, 4)) {
    assert.ok(
      await snapshotOf(factory, storeOf(evicted)),
      `${evicted} keeps its IDB snapshot after LRU eviction`
    );
  }

  // Accessing ws5 refreshes its LRU position ahead of ws6.
  index.calls.indexed.length = 0;
  assert.deepEqual(
    (await engine.search(++reqId, storeOf('ws5'), 'ws5', 'shared')).map(
      hit => hit.docId
    ),
    ['doc-ws5']
  );
  assert.equal(index.calls.closed.length, 4);
  assert.deepEqual(index.calls.indexed, []);

  // Re-searching evicted ws1 evicts ws6 (now LRU), rehydrates from IDB snapshot,
  // re-indexes zero pages, and returns consistent hits.
  const openBefore = index.calls.open.length;
  const ws1Hits = await engine.search(
    ++reqId,
    storeOf('ws1'),
    'ws1',
    'beacon ws1'
  );
  assert.deepEqual(
    ws1Hits.map(hit => hit.docId),
    ['doc-ws1']
  );
  assert.equal(index.liveCount, 2);
  assert.equal(index.calls.maxLive, 2);
  assert.equal(index.calls.closed.length, 5);
  assert.ok(index.calls.closed.at(-1).endsWith(`:${storeOf('ws6')}`));
  assert.ok(index.calls.open[openBefore].snapshot instanceof Uint8Array);
  assert.deepEqual(index.calls.indexed, []);

  // Changes written while ws6 was evicted are picked up on next search via clocks.
  await writeDocs(factory, storeOf('ws6'), {
    [`doc-ws6`]: { ms: 30, snapshot: 'updated lantern ws6' },
  });
  new BroadcastChannel(`idb:${storeOf('ws6')}`).postMessage({
    type: 'changes',
  });
  const ws6Hits = await engine.search(
    ++reqId,
    storeOf('ws6'),
    'ws6',
    'lantern'
  );
  assert.deepEqual(
    ws6Hits.map(hit => hit.docId),
    ['doc-ws6']
  );

  await engine.close();
});

void test('forgetting a store while its opening search awaits LRU eviction snapshot persistence resolves without deadlock', async () => {
  const { factory, connections, index, engine } = setup();
  const storeA = 'local:workspace:ws-a';
  const storeB = 'local:workspace:ws-b';
  const storeC = 'local:workspace:ws-c';

  for (const [store, ws] of [
    [storeA, 'ws-a'],
    [storeB, 'ws-b'],
    [storeC, 'ws-c'],
  ]) {
    await writeDocs(factory, store, {
      [ws]: { ms: 10, snapshot: JSON.stringify([`doc-${ws}`]) },
      [`doc-${ws}`]: { ms: 20, snapshot: `beacon ${ws}` },
    });
  }

  // Fill MAX_LIVE_SLOTS = 2 with B and C (both keep unpersisted checkpoints).
  await engine.search(1, storeB, 'ws-b', 'beacon');
  await engine.search(2, storeC, 'ws-c', 'beacon');

  // Hold the readwrite snapshot commit for B's eviction while search(A) runs.
  const cacheConn = connections.find(({ name }) => name === SEARCH_CACHE_DB);
  assert.ok(cacheConn);
  const origTx = cacheConn.db.transaction.bind(cacheConn.db);
  /** @type {(() => void) | null} */
  let releaseWrite = null;
  let writeStarted = false;
  cacheConn.db.transaction = (storeNames, mode) => {
    const tx = origTx(storeNames, mode);
    if (mode !== 'readwrite' || writeStarted) return tx;
    writeStarted = true;
    const gate = new Promise(resolve => {
      releaseWrite = resolve;
    });
    let completeHandler = null;
    Object.defineProperty(tx, 'oncomplete', {
      get: () => event => {
        void gate.then(() => completeHandler?.(event));
      },
      set: fn => {
        completeHandler = fn;
      },
    });
    return tx;
  };

  const searchA = engine.search(3, storeA, 'ws-a', 'beacon');
  while (!writeStarted) await flush();
  await flush();

  // Forget A while A's openIndex is still awaiting B's eviction write.
  const forgotA = engine.forget(storeA);
  await flush();

  // Unblock B's snapshot write: forget(A) and search(A) must settle cleanly.
  releaseWrite?.();
  assert.deepEqual(await searchA, []);
  await forgotA;
  assert.equal(await snapshotOf(factory, storeA), undefined);
  assert.ok(await snapshotOf(factory, storeB));
  assert.ok(index.liveCount <= MAX_LIVE_SLOTS);

  await engine.close();
});

void test('releaseStore never cold-starts a worker, releases idle slots without deleting IDB snapshots, and waits for active searches', async () => {
  let clock = 0;
  const { FakeWorker, created } = createWorkerDouble((worker, message) => {
    if (message.type === 'search') {
      worker.onmessage({ data: { type: 'hits', id: message.id, hits: [] } });
    }
  });
  const client = createSearchClient({ Worker: FakeWorker, now: () => clock });

  // Calling releaseStore before the worker starts does not spawn one.
  client.releaseStore(STORE);
  assert.equal(created.length, 0);

  // While the worker is running, releaseStore posts `{ type: 'release', dbName }`.
  await client.searchBlocks(STORE, WORKSPACE, 'alpha');
  assert.equal(created.length, 1);
  client.releaseStore(STORE);
  assert.deepEqual(created[0].messages.at(-1), {
    type: 'release',
    dbName: STORE,
  });

  // After worker failure during cooldown, releaseStore does not respawn a worker.
  created[0].onerror({ message: 'stopped' });
  client.releaseStore(STORE);
  assert.equal(created.length, 1);

  // On the engine side, release closes an active slot only after its search finishes
  // and keeps the persisted IDB snapshot for seamless rehydration.
  const { factory } = createFactory();
  const index = createFakeIndex();
  /** @type {Array<() => void>} */
  const held = [];
  const engine = createSearchEngine({
    index,
    indexedDB: factory,
    BroadcastChannel: createBroadcastBus(),
    setTimeout: (fn, ms) => (ms ? 0 : held.push(fn)),
    clearTimeout: () => {},
  });
  const pages = Array.from({ length: PAGE_BATCH + 1 }, (_, at) => `p${at}`);
  await writeDocs(factory, STORE, {
    [WORKSPACE]: { ms: 10, snapshot: JSON.stringify(pages) },
    ...Object.fromEntries(
      pages.map((id, at) => [id, { ms: 20 + at, snapshot: `page ${id}` }])
    ),
  });

  const activeSearch = engine.search(
    1,
    STORE,
    WORKSPACE,
    `page p${PAGE_BATCH}`
  );
  while (!held.length) await flush();
  const releasePromise = engine.release(STORE);
  await flush();
  assert.equal(
    index.calls.closed.length,
    0,
    'active slot is not closed mid-search'
  );

  held.shift()();
  assert.deepEqual(
    (await activeSearch).map(hit => hit.docId),
    [`p${PAGE_BATCH}`]
  );
  await releasePromise;
  assert.equal(index.liveCount, 0);
  assert.equal(index.calls.closed.length, 1);
  assert.ok(
    await snapshotOf(factory, STORE),
    'release keeps the IDB snapshot intact'
  );

  // Next search rehydrates from the preserved snapshot without re-indexing pages.
  index.calls.indexed.length = 0;
  let done = false;
  const rehydrated = engine
    .search(2, STORE, WORKSPACE, 'page p0')
    .finally(() => (done = true));
  while (!done) {
    held.shift()?.();
    await flush();
  }
  assert.deepEqual(
    (await rehydrated).map(hit => hit.docId),
    ['p0']
  );
  assert.ok(index.calls.open[1].snapshot instanceof Uint8Array);
  assert.deepEqual(index.calls.indexed, []);

  await engine.close();
});

void test('the desktop search reads the replica store of each shell workspace and forgets deleted stores', async () => {
  const { FakeWorker, created } = createWorkerDouble((worker, message) => {
    if (message.type === 'search') {
      worker.onmessage({ data: { type: 'hits', id: message.id, hits: [] } });
    } else if (message.type === 'forget') {
      worker.onmessage({ data: { type: 'forgotten', id: message.id } });
    }
  });
  const indexedDB = createMemoryIdbFactory();
  let writes = 0;
  let flushes = 0;
  const search = createDesktopSearch(
    { Worker: FakeWorker, indexedDB },
    {},
    () => ({
      flush: async () => {
        flushes += 1;
      },
      committedWrites: () => writes,
    })
  );
  // Two accounts can open the same remote workspace. The shell shows each as a
  // workspace ID of its own, and each has a replica store of its own.
  const replicaA = 'affine-cloud@https%3A%2F%2Fapp.example|a:workspace:ws';
  const replicaB = 'affine-cloud@https%3A%2F%2Fapp.example|b:workspace:ws';
  const replica = replicaA;

  // Deleting a store before any search creates no cache.
  await search.forgetStore(STORE);
  assert.deepEqual(await indexedDB.databases(), []);
  assert.equal(created.length, 0);

  const searched = async shellId => {
    const sent = created[0]?.messages.length ?? 0;
    const hits = await search.searchBlocks(shellId, 'alpha');
    if (hits === null) {
      assert.equal(created[0].messages.length, sent, 'no search was sent');
      return null;
    }
    const { type, dbName, workspaceId, changed } = created[0].messages.at(-1);
    assert.equal(type, 'search');
    return [dbName, workspaceId, changed];
  };
  // A local search flushes the local store first and tells the worker
  // whether the page wrote since the last search of the store.
  assert.deepEqual(await searched(WORKSPACE), [STORE, WORKSPACE, true]);
  assert.deepEqual(await searched(WORKSPACE), [STORE, WORKSPACE, false]);
  writes += 1;
  assert.deepEqual(await searched(WORKSPACE), [STORE, WORKSPACE, true]);
  assert.equal(flushes, 3);
  search.openReplica('cloud-a', WORKSPACE, replicaA);
  search.openReplica('cloud-b', WORKSPACE, replicaB);
  for (const [shellId, expected] of [
    ['cloud-a', [replicaA, WORKSPACE, false]],
    ['cloud-b', [replicaB, WORKSPACE, false]],
    ['cloud-a', [replicaA, WORKSPACE, false]],
    [WORKSPACE, [STORE, WORKSPACE, false]],
  ]) {
    assert.deepEqual(await searched(shellId), expected, shellId);
  }
  // Closing another store keeps the replica. A cloud workspace without a
  // replica has no store to search, and the search reads no local store.
  search.closeReplica('cloud-a', replicaB);
  assert.deepEqual(await searched('cloud-a'), [replicaA, WORKSPACE, false]);
  search.closeReplica('cloud-a', replicaA);
  assert.equal(await searched('cloud-a'), null);
  assert.deepEqual(await searched('cloud-b'), [replicaB, WORKSPACE, false]);

  await search.forgetStore(replica);
  assert.equal(
    await createDesktopSearch({}).searchBlocks(WORKSPACE, 'alpha'),
    null,
    'a failed search resolves null'
  );
  assert.deepEqual(created[0].messages.at(-1), {
    type: 'forget',
    id: created[0].messages.at(-1).id,
    dbName: replica,
  });
});

void test('a cloud replica tells the search its shell workspace ID and store', async () => {
  const calls = [];
  const search = {
    openReplica: (shellId, workspaceId, dbName, hooks) => {
      assert.equal(typeof hooks?.flush, 'function');
      assert.equal(typeof hooks?.committedWrites, 'function');
      calls.push(['open', shellId, workspaceId, dbName]);
    },
    closeReplica: (...args) => calls.push(['close', ...args]),
    forgetStore: async dbName => calls.push(['forget', dbName]),
  };
  const origin = 'https://app.example';
  const cloud = createDesktopCloud(
    {
      indexedDB: Object.assign(createMemoryIdbFactory(), {
        deleteDatabase() {
          const request = {};
          queueMicrotask(() => request.onsuccess?.());
          return request;
        },
      }),
      BroadcastChannel: createBroadcastBus(),
      crypto: globalThis.crypto,
      WebSocket: class {},
      setTimeout,
    },
    origin,
    undefined,
    async () => {},
    search
  );
  const store = formatIdbName({
    flavour: 'affine-cloud',
    type: 'workspace',
    id: WORKSPACE,
    account: { origin, userId: 'a' },
  });
  const replica = await cloud.openWorkspace(origin, 'a', WORKSPACE, 'cloud-a');
  replica.close();
  const deleted = await cloud.openWorkspace(origin, 'a', WORKSPACE, 'cloud-a');
  await deleted.discard();
  assert.deepEqual(calls, [
    ['open', 'cloud-a', WORKSPACE, store],
    ['close', 'cloud-a', store],
    ['open', 'cloud-a', WORKSPACE, store],
    ['close', 'cloud-a', store],
    ['forget', store],
  ]);
});

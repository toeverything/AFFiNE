import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { gunzipSync } from 'node:zlib';

import {
  BATCH_ID_HEADER,
  BATCH_SEQ_HEADER,
  createTelemetryOutbox,
  isPermanentRejection,
  KEEPALIVE_MAX_BYTES,
  OUTBOX_DB_NAME,
  OUTBOX_STORE,
} from '../src/telemetry-outbox.js';
import { createMemoryIdbFactory } from './memory-idb.mjs';

const ENDPOINT = 'https://app.example.com/api/telemetry';

/**
 * A `fetch` double. Each call takes the next answer: a status, or `'offline'` for a network
 * error. Without answers left it answers `204`.
 *
 * @param {Array<number | 'offline'>} answers
 */
function scriptedFetch(answers = []) {
  /** @type {Array<{ url: string, init: RequestInit }>} */
  const calls = [];
  const fetch = async (url, init) => {
    calls.push({ url: String(url), init });
    const answer = answers.shift() ?? 204;
    if (answer === 'offline') throw new TypeError('Failed to fetch');
    return { status: answer };
  };
  return { fetch, calls };
}

/** A batch of `size` bytes that does not compress. */
function noise(size, seed) {
  const bytes = new Uint8Array(size);
  let x = seed * 2654435761;
  for (let i = 0; i < size; i += 1) {
    x = (x * 1103515245 + 12345) >>> 0;
    bytes[i] = x >>> 24;
  }
  return bytes;
}

/**
 * A `fetch` double whose answers wait until the test releases them, in call order.
 */
function heldFetch() {
  /** @type {Array<{ init: RequestInit, answer: (status: number) => void }>} */
  const calls = [];
  const fetch = (url, init) =>
    new Promise(resolve => {
      calls.push({ init, answer: status => resolve({ status }) });
    });
  const seqs = () => calls.map(call => call.init.headers[BATCH_SEQ_HEADER]);
  return { fetch, calls, seqs };
}

/** Let every queued microtask and IndexedDB double callback run. */
async function settled(outbox) {
  for (let i = 0; i < 4; i += 1) {
    await new Promise(resolve => setImmediate(resolve));
    await outbox.idle();
  }
}

function storedRecords(factory) {
  const store = factory.getMeta(OUTBOX_DB_NAME)?.stores.get(OUTBOX_STORE);
  return store ? [...store.records.values()].map(r => r.value) : [];
}

function ids(n) {
  let next = 0;
  return () => `batch-${n}-${(next += 1)}`;
}

function visibilityTarget() {
  const listeners = new Set();
  return {
    visibilityState: 'visible',
    addEventListener: (type, fn) =>
      type === 'visibilitychange' && listeners.add(fn),
    removeEventListener: (type, fn) => listeners.delete(fn),
    hide() {
      this.visibilityState = 'hidden';
      for (const fn of listeners) fn();
    },
    get listenerCount() {
      return listeners.size;
    },
  };
}

void test('a sealed batch is in its own database before the page hides', async () => {
  const factory = createMemoryIdbFactory();
  const { fetch, calls } = scriptedFetch();
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch,
    CompressionStream: null,
    newBatchId: ids(1),
  });
  const seq = await outbox.seal(noise(100, 1));
  assert.equal(seq, 1);
  assert.deepEqual(storedRecords(factory), [
    {
      endpoint: ENDPOINT,
      id: 'batch-1-1',
      encoding: 'identity',
      body: noise(100, 1),
    },
  ]);
  assert.deepEqual(
    (await factory.databases()).map(db => db.name),
    [OUTBOX_DB_NAME]
  );
  assert.equal(calls.length, 0);
});

void test('gzip compresses a batch when it is smaller, else the raw ATEL bytes stay', async () => {
  const cases = [
    { name: 'compressible', bytes: new Uint8Array(4096).fill(7), gzip: true },
    { name: 'noise', bytes: noise(512, 2), gzip: false },
    {
      name: 'no CompressionStream',
      bytes: new Uint8Array(4096).fill(7),
      gzip: false,
      off: true,
    },
  ];
  for (const { name, bytes, gzip, off } of cases) {
    const factory = createMemoryIdbFactory();
    const { fetch, calls } = scriptedFetch();
    const outbox = createTelemetryOutbox({
      endpoint: ENDPOINT,
      indexedDB: factory,
      fetch,
      ...(off ? { CompressionStream: null } : {}),
      newBatchId: ids(2),
    });
    await outbox.seal(bytes);
    assert.equal(await outbox.flush(), 1, name);
    const { init } = calls[0];
    assert.equal(
      init.headers['Content-Encoding'],
      gzip ? 'gzip' : 'identity',
      name
    );
    assert.equal(init.headers[BATCH_ID_HEADER], 'batch-2-1', name);
    assert.equal(init.headers[BATCH_SEQ_HEADER], '1', name);
    const body = gzip ? new Uint8Array(gunzipSync(init.body)) : init.body;
    assert.deepEqual(body, bytes, name);
    if (gzip) assert.ok(init.body.byteLength < bytes.byteLength, name);
  }
});

void test('a hidden page sends with keepalive only the oldest batches that fit 60 KiB', async () => {
  const factory = createMemoryIdbFactory();
  const { fetch, calls } = scriptedFetch();
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch,
    CompressionStream: null,
    newBatchId: ids(3),
  });
  const sizes = [20 * 1024, 30 * 1024, 20 * 1024, 1024];
  for (const [i, size] of sizes.entries())
    await outbox.seal(noise(size, i + 3));
  const page = visibilityTarget();
  const detach = outbox.attach(page);
  page.hide();
  // The requests start in the event, before any await.
  assert.deepEqual(
    calls.map(call => [
      call.init.keepalive,
      call.init.method,
      call.init.body.byteLength,
    ]),
    [
      [true, 'POST', 20 * 1024],
      [true, 'POST', 30 * 1024],
    ]
  );
  assert.ok(20 * 1024 + 30 * 1024 <= KEEPALIVE_MAX_BYTES);
  await outbox.idle();
  await new Promise(resolve => setImmediate(resolve));
  await outbox.idle();
  assert.deepEqual(outbox.pendingSeqs(), [3, 4]);
  assert.deepEqual(
    storedRecords(factory).map(r => r.id),
    ['batch-3-3', 'batch-3-4']
  );
  detach();
  assert.equal(page.listenerCount, 0);

  // A single batch above the budget never goes with keepalive and waits for a flush.
  const big = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: createMemoryIdbFactory(),
    fetch,
    CompressionStream: null,
  });
  await big.seal(noise(KEEPALIVE_MAX_BYTES + 1, 9));
  calls.length = 0;
  assert.equal(big.flushKeepalive().length, 0);
  assert.equal(calls.length, 0);
  assert.equal(await big.flush(), 1);
  assert.equal(calls[0].init.keepalive, false);
});

void test('failed sends stay and the next page sends them again in batch_seq order with the same IDs', async () => {
  const factory = createMemoryIdbFactory();
  const first = scriptedFetch([200, 503]);
  const page1 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: first.fetch,
    CompressionStream: null,
    newBatchId: ids(4),
  });
  for (let i = 0; i < 3; i += 1) await page1.seal(noise(64, i + 10));
  assert.equal(await page1.flush(), 1);
  // The 503 stops the flush, so the third batch never goes before the second.
  assert.deepEqual(
    first.calls.map(call => call.init.headers[BATCH_ID_HEADER]),
    ['batch-4-1', 'batch-4-2']
  );
  assert.deepEqual(page1.pendingSeqs(), [2, 3]);
  assert.equal(page1.stats.sendFailures, 1);

  const offline = scriptedFetch(['offline']);
  const page2 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: offline.fetch,
  });
  assert.equal(await page2.flush(), 0);
  assert.deepEqual(page2.pendingSeqs(), [2, 3]);
  assert.equal(storedRecords(factory).length, 2);

  const online = scriptedFetch();
  const page3 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: online.fetch,
  });
  await page3.seal(noise(64, 20));
  assert.equal(await page3.flush(), 3);
  assert.deepEqual(
    online.calls.map(call => [
      call.init.headers[BATCH_SEQ_HEADER],
      call.init.headers[BATCH_ID_HEADER],
    ]),
    [
      ['2', 'batch-4-2'],
      ['3', 'batch-4-3'],
      ['4', online.calls[2].init.headers[BATCH_ID_HEADER]],
    ]
  );
  assert.deepEqual(online.calls[0].init.body, noise(64, 11));
  assert.deepEqual(storedRecords(factory), []);
});

void test('the outbox keeps at most maxBatches batches and drops the oldest first', async () => {
  for (const indexedDB of [createMemoryIdbFactory(), null]) {
    const { fetch, calls } = scriptedFetch();
    const outbox = createTelemetryOutbox({
      endpoint: ENDPOINT,
      indexedDB,
      fetch,
      CompressionStream: null,
      maxBatches: 3,
      newBatchId: ids(5),
    });
    for (let i = 0; i < 5; i += 1) await outbox.seal(noise(16, i + 30));
    assert.deepEqual(outbox.pendingSeqs(), [3, 4, 5]);
    assert.equal(outbox.stats.droppedOverflow, 2);
    if (indexedDB) {
      assert.deepEqual(
        storedRecords(indexedDB).map(r => r.id),
        ['batch-5-3', 'batch-5-4', 'batch-5-5']
      );
    }
    assert.equal(await outbox.flush(), 3);
    assert.deepEqual(
      calls.map(call => call.init.headers[BATCH_ID_HEADER]),
      ['batch-5-3', 'batch-5-4', 'batch-5-5']
    );
  }
});

void test('storage and network failures never throw out of the outbox', async () => {
  const throwingFetch = () => {
    throw new Error('fetch is gone');
  };
  const brokenFactory = {
    open() {
      throw new Error('IndexedDB is blocked');
    },
  };
  const broken = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: /** @type {any} */ (brokenFactory),
    fetch: throwingFetch,
    CompressionStream: null,
  });
  assert.equal(await broken.seal(noise(8, 40)), 1);
  assert.equal(await broken.flush(), 0);
  assert.deepEqual(broken.flushKeepalive().length, 1);
  assert.equal(broken.stats.errors, 1);
  assert.equal(broken.stats.sendFailures, 2);
  assert.equal(await broken.seal(new Uint8Array()), null);
  assert.equal(await broken.seal(/** @type {any} */ ('not bytes')), null);

  const factory = createMemoryIdbFactory();
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: scriptedFetch().fetch,
    CompressionStream: null,
  });
  await outbox.seal(noise(8, 41));
  factory.failNextWriteTransaction(new Error('QuotaExceededError'));
  assert.equal(await outbox.seal(noise(8, 42)), null);
  assert.deepEqual(outbox.pendingSeqs(), [1]);
  assert.equal(outbox.stats.errors, 1);
  assert.equal(storedRecords(factory).length, 1);
});

void test('the outbox never uses sendBeacon and imports nothing', async () => {
  const source = await readFile(
    new URL('../src/telemetry-outbox.js', import.meta.url),
    'utf8'
  );
  assert.ok(!source.includes('sendBeacon('));
  assert.ok(!/^import /m.test(source));
});

void test('an outbox reads, sends, and drops only the batches of its own endpoint', async () => {
  const factory = createMemoryIdbFactory();
  const options = { indexedDB: factory, CompressionStream: null };
  const a = createTelemetryOutbox({
    ...options,
    endpoint: ENDPOINT,
    fetch: scriptedFetch().fetch,
    newBatchId: ids(6),
  });
  await a.seal(noise(16, 50));
  const other = scriptedFetch();
  const b = createTelemetryOutbox({
    ...options,
    endpoint: 'https://other.example.com/telemetry',
    fetch: other.fetch,
    maxBatches: 1,
  });
  assert.equal(await b.flush(), 0);
  await b.seal(noise(16, 51));
  await b.seal(noise(16, 52));
  assert.equal(b.stats.droppedOverflow, 1);
  assert.equal(await b.flush(), 1);
  assert.deepEqual(
    other.calls.map(call => call.url),
    ['https://other.example.com/telemetry']
  );
  assert.deepEqual(
    storedRecords(factory).map(r => r.id),
    ['batch-6-1']
  );
  const again = scriptedFetch();
  const a2 = createTelemetryOutbox({
    ...options,
    endpoint: ENDPOINT,
    fetch: again.fetch,
  });
  assert.equal(await a2.flush(), 1);
  assert.equal(again.calls[0].init.headers[BATCH_ID_HEADER], 'batch-6-1');
});

void test('no batch overtakes an older batch on its way', async () => {
  for (const first of ['flush', 'keepalive']) {
    const held = heldFetch();
    const outbox = createTelemetryOutbox({
      endpoint: ENDPOINT,
      indexedDB: createMemoryIdbFactory(),
      fetch: held.fetch,
      CompressionStream: null,
    });
    await outbox.seal(noise(16, 60));
    await outbox.seal(noise(16, 61));
    const running =
      first === 'flush' ? outbox.flush() : Promise.all(outbox.flushKeepalive());
    await settled(outbox);
    assert.deepEqual(
      held.seqs(),
      first === 'flush' ? ['1'] : ['1', '2'],
      first
    );
    // The other path waits behind batch 1.
    const other =
      first === 'flush' ? outbox.flushKeepalive().length : await outbox.flush();
    assert.equal(other, 0, first);
    assert.deepEqual(
      held.seqs(),
      first === 'flush' ? ['1'] : ['1', '2'],
      first
    );
    for (const call of held.calls) call.answer(204);
    await settled(outbox);
    held.calls.at(-1)?.answer(204);
    await running;
    await settled(outbox);
    assert.deepEqual(outbox.pendingSeqs(), [], first);
  }
});

void test('batches of an earlier page go out with a concurrent seal and on a cold hidden page', async () => {
  const factory = createMemoryIdbFactory();
  const page1 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: scriptedFetch(['offline']).fetch,
    CompressionStream: null,
    newBatchId: ids(7),
  });
  await page1.seal(noise(16, 70));
  await page1.seal(noise(16, 71));
  assert.equal(await page1.flush(), 0);

  const page2Fetch = scriptedFetch(['offline']);
  const page2 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: page2Fetch.fetch,
    CompressionStream: null,
    newBatchId: ids(8),
  });
  const [seq] = await Promise.all([page2.seal(noise(16, 72)), page2.flush()]);
  assert.equal(seq, 3);
  assert.deepEqual(page2.pendingSeqs(), [1, 2, 3]);

  const cold = scriptedFetch();
  const page3 = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: cold.fetch,
    CompressionStream: null,
  });
  const target = visibilityTarget();
  page3.attach(target);
  target.hide();
  await settled(page3);
  assert.deepEqual(
    cold.calls.map(call => [
      call.init.keepalive,
      call.init.headers[BATCH_ID_HEADER],
    ]),
    [
      [true, 'batch-7-1'],
      [true, 'batch-7-2'],
      [true, 'batch-8-1'],
    ]
  );
  assert.deepEqual(storedRecords(factory), []);
});

void test('a flush also sends the batches sealed while it runs', async () => {
  const held = heldFetch();
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: createMemoryIdbFactory(),
    fetch: held.fetch,
    CompressionStream: null,
  });
  await outbox.seal(noise(16, 80));
  const running = outbox.flush();
  await settled(outbox);
  await outbox.seal(noise(16, 81));
  held.calls[0].answer(204);
  await settled(outbox);
  assert.deepEqual(held.seqs(), ['1', '2']);
  held.calls[1].answer(204);
  assert.equal(await running, 2);
});

void test('a permanent 4xx drops the batch, other failures keep it', async () => {
  const cases = [
    [400, true],
    [404, true],
    [413, true],
    [408, false],
    [429, false],
    [500, false],
    [503, false],
    ['offline', false],
  ];
  for (const [status, dropped] of cases) {
    if (typeof status === 'number') {
      assert.equal(isPermanentRejection(status), dropped, String(status));
    }
    const { fetch, calls } = scriptedFetch([status, 204]);
    const outbox = createTelemetryOutbox({
      endpoint: ENDPOINT,
      indexedDB: createMemoryIdbFactory(),
      fetch,
      CompressionStream: null,
    });
    await outbox.seal(noise(16, 90));
    await outbox.seal(noise(16, 91));
    assert.equal(await outbox.flush(), dropped ? 1 : 0, String(status));
    assert.equal(outbox.stats.droppedRejected, dropped ? 1 : 0, String(status));
    assert.deepEqual(
      outbox.pendingSeqs(),
      dropped ? [] : [1, 2],
      String(status)
    );
    assert.equal(calls.length, dropped ? 2 : 1, String(status));
  }
});

void test('memory batches keep a rising batch_seq after the queue empties', async () => {
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: null,
    fetch: scriptedFetch().fetch,
    CompressionStream: null,
  });
  assert.equal(await outbox.seal(noise(8, 100)), 1);
  assert.equal(await outbox.flush(), 1);
  assert.equal(await outbox.seal(noise(8, 101)), 2);
});

void test('seal copies the bytes before it waits', async () => {
  const factory = createMemoryIdbFactory();
  const outbox = createTelemetryOutbox({
    endpoint: ENDPOINT,
    indexedDB: factory,
    fetch: scriptedFetch().fetch,
  });
  const memory = new Uint8Array(4096).fill(3);
  const sealing = outbox.seal(memory.subarray(0, 2048));
  memory.fill(9);
  await sealing;
  const [record] = storedRecords(factory);
  assert.equal(record.encoding, 'gzip');
  assert.deepEqual(
    new Uint8Array(gunzipSync(record.body)),
    new Uint8Array(2048).fill(3)
  );
});

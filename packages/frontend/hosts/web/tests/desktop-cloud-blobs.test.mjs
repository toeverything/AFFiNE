import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createWebHttpTransport } from '../src/cloud-transport.js';
import { createIdbWorkspaceStorage } from '../src/idb-storage.js';
import { createBroadcastBus, createMemoryIdbFactory } from './memory-idb.mjs';

const PEER = 'https://app.affine.pro';

const open = indexedDB =>
  createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'ws-blobs',
    account: { origin: PEER, userId: 'alice' },
    indexedDB,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1000,
  });

const blob = (blobKey, bytes, blobSync) => ({
  blobKey,
  data: Uint8Array.from(bytes),
  mime: 'image/png',
  blobPeer: PEER,
  blobSync,
});

void test('a synchronous quota error in a desktop write callback aborts the batch and preserves it for replay', async t => {
  const quota = new DOMException('Test quota reached', 'QuotaExceededError');
  const failures = [];
  const committed = t.mock.fn();
  t.mock.method(console, 'warn', () => {});
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'desktop-callback-quota',
    indexedDB: createMemoryIdbFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    desktopReplica: true,
    onDocWriteFailure: error => failures.push(error),
    onDocOpsCommitted: committed,
    setTimeout: () => assert.fail('a quota failure must pause without a timer'),
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  let abort;
  let inject = true;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readwrite' || !inject) return tx;
    const updates = tx.objectStore('updates');
    const objectStore = tx.objectStore.bind(tx);
    const add = updates.add.bind(updates);
    updates.add = record => {
      const request = add(record);
      if (record.docId === 'second') {
        inject = false;
        throw quota;
      }
      return request;
    };
    tx.objectStore = name => (name === 'updates' ? updates : objectStore(name));
    abort = t.mock.method(tx, 'abort');
    return tx;
  });

  const ops = ['first', 'second'].map((docId, i) => ({
    docId,
    bin: Uint8Array.of(i + 1),
    pendingWrite: ['writer', i + 1],
  }));
  await assert.rejects(storage.writeDocOpsNow(ops), error => error === quota);
  // The test double otherwise turns an escaped listener exception into a request error.
  assert.deepEqual(
    abort.mock.calls.map(call => call.arguments),
    [[]]
  );
  assert.deepEqual(failures, [quota]);
  assert.equal(committed.mock.callCount(), 0);
  const before = await storage.readDesktopDocs(['first', 'second']);
  assert.deepEqual(
    before.map(doc => [doc.frames, doc.writes]),
    [
      [[], []],
      [[], []],
    ]
  );

  const replay = storage.retryPausedWrites();
  assert.ok(replay);
  await replay;
  assert.equal(storage.retryPausedWrites(), null);
  assert.equal(committed.mock.callCount(), 1);
  const after = await storage.readDesktopDocs(['first', 'second']);
  assert.deepEqual(
    after.map(doc => [doc.frames.map(bin => [...bin]), doc.writes]),
    [
      [[[1]], [['writer', 1]]],
      [[[2]], [['writer', 2]]],
    ]
  );
});

void test('a replica store keeps blob upload states across a restart', async t => {
  const indexedDB = createMemoryIdbFactory();
  const storage = open(indexedDB);
  t.after(() => storage.close());
  await storage.open();
  // (key, upload state of the write, receipt before the write)
  await storage.writeDocOpsNow([
    { blobPeer: PEER, blobReceipt: 'confirmed-early', uploadedAt: 900 },
    blob('mine', [1, 2], 'pending'),
    blob('theirs', [3], 'uploaded'),
    blob('confirmed-early', [4], 'pending'),
    blob('confirmed-later', [5], 'pending'),
    { blobPeer: PEER, blobReceipt: 'confirmed-later', uploadedAt: 950 },
  ]);
  storage.close();

  const restarted = open(indexedDB);
  t.after(() => restarted.close());
  await restarted.open();
  const pending = await restarted.listPendingBlobUploads(PEER);
  assert.deepEqual(
    pending.map(({ key, mime, data }) => [key, mime, [...data]]),
    [['mine', 'image/png', [1, 2]]]
  );
  const fetched = await restarted.getBlob('theirs');
  assert.deepEqual([...fetched.data], [3]);
  assert.equal(fetched.mime, 'image/png');
  assert.deepEqual(await restarted.listPendingBlobUploads('other-server'), []);
});

void test('cancel aborts a pending blob upload', async () => {
  const transport = createWebHttpTransport({
    origin: PEER,
    fetchImpl: (_url, { signal }) =>
      new Promise((_resolve, reject) => {
        signal.addEventListener('abort', () => reject(signal.reason), {
          once: true,
        });
      }),
  });
  const pending = transport.startRequest({ url: '/graphql', method: 'POST' });
  pending.cancel();
  await assert.rejects(pending.result, { name: 'AbortError' });
});

void test('listBlobSizes reflects persisted blobs without re-reading blobData', async t => {
  const indexedDB = createMemoryIdbFactory();
  const storage = open(indexedDB);
  t.after(() => storage.close());
  await storage.open();
  await storage.writeDocOpsNow([
    blob('k1', [1, 2, 3], 'uploaded'),
    blob('k2', [4, 5, 6, 7, 8], 'pending'),
  ]);
  const sizes = await storage.listBlobSizes();
  sizes.sort((a, b) => a[0].localeCompare(b[0]));
  assert.deepEqual(sizes, [
    ['k1', 3],
    ['k2', 5],
  ]);
});

void test('writePrefetchedBlobs quota failure never blocks mandatory docWrites FIFO', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const origin = 'https://app.affine.pro';
  const userId = 'alice';
  const id = 'ws-prefetch-quota';
  const indexedDB = createMemoryIdbFactory();
  const st = createIdbWorkspaceStorage({
    indexedDB,
    flavour: 'affine-cloud',
    type: 'workspace',
    id,
    account: { origin, userId },
  });
  const db = await st.open();
  const rawTx = db.transaction.bind(db);
  let low = true;
  let hooks;
  db.transaction = (stores, mode) => {
    if (mode === 'readwrite' && low && stores.includes('blobData')) {
      indexedDB.failNextWriteTransaction(
        new DOMException('no space for image', 'QuotaExceededError')
      );
    }
    return rawTx(stores, mode);
  };
  const wrapped = {
    open() {
      const r = { result: db };
      queueMicrotask(() => r.onsuccess?.({ target: r }));
      return r;
    },
  };
  const cloud = createDesktopCloud(
    { indexedDB: wrapped, crypto: globalThis.crypto, setTimeout },
    origin,
    null,
    async () => {},
    {
      openReplica: (_s, _id, _db, h) => {
        hooks = h;
      },
      closeReplica() {},
    }
  );
  const io = await cloud.openWorkspace(origin, userId, id, 'demo');
  t.after(() => {
    io.close();
    st.close();
  });

  const edit = docId => ({ docId, bin: Uint8Array.of(1, 2), local: true });
  io.persist([edit('before')], []);
  await hooks.flush();

  const res = await io.writePrefetchedBlobs([
    { key: 'image', mime: 'image/png', data: new Uint8Array(64) },
  ]);
  assert.deepEqual(res, { written: [], skipped: [], quotaExceeded: true });
  assert.equal(io.storageFailed(), false);
  assert.equal(io.pendingWrites(), 0);

  io.persist([edit('after')], []);
  await hooks.flush();
  const onDisk = await st.listDocIds();
  assert.ok(onDisk.includes('before'));
  assert.ok(onDisk.includes('after'));
  assert.equal(io.storageFailed(), false);
  assert.equal(io.pendingWrites(), 0);
  assert.deepEqual(await io.listBlobSizes(), []);
});

void test('writePrefetchedBlobs skips tombstoned blobs per-key without updating catalog', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const { createBroadcastBus } = await import('./memory-idb.mjs');
  const origin = 'https://app.affine.pro';
  const indexedDB = createMemoryIdbFactory();
  const bus = createBroadcastBus();
  const openIo = async () => {
    let hooks;
    const cloud = createDesktopCloud(
      {
        indexedDB,
        BroadcastChannel: bus,
        crypto: globalThis.crypto,
        setTimeout,
      },
      origin,
      null,
      async () => {},
      {
        openReplica: (_s, _id, _db, h) => {
          hooks = h;
        },
        closeReplica() {},
      }
    );
    const io = await cloud.openWorkspace(
      origin,
      'alice',
      'ws-tombstone',
      'demo'
    );
    return [io, hooks];
  };
  const [a] = await openIo();
  const [b, hb] = await openIo();
  t.after(() => {
    a.close();
    b.close();
  });

  b.persist(
    [
      {
        blobKey: 'gone',
        mime: 'image/png',
        data: Uint8Array.of(1, 2, 3),
        blobSync: 'uploaded',
      },
    ],
    []
  );
  await hb.flush();
  b.persist([{ blobKey: 'gone', removed: true }], []);
  await hb.flush();

  const revSelfBefore = a.blobCatalogRevision();
  const revPeerBefore = b.blobCatalogRevision();
  const uploadPeerBefore = b.blobUploadRevision();
  const res = await a.writePrefetchedBlobs([
    { key: 'gone', mime: 'image/png', data: Uint8Array.of(1, 2, 3) },
    { key: 'live', mime: 'image/png', data: Uint8Array.of(4, 5) },
  ]);
  assert.deepEqual(res, {
    written: ['live'],
    skipped: ['gone'],
    quotaExceeded: false,
  });
  assert.equal(a.blobCatalogRevision(), revSelfBefore);
  assert.notEqual(b.blobCatalogRevision(), revPeerBefore);
  assert.equal(b.blobUploadRevision(), uploadPeerBefore);
  assert.deepEqual(await b.listBlobSizes(), [['live', 2]]);
  assert.equal(await b.readBlob('gone'), null);
  assert.deepEqual(await b.pendingBlobUploads(), []);
});

void test('foreground blob write after deletion survives delayed delete broadcast', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const { createBroadcastBus } = await import('./memory-idb.mjs');
  const origin = 'https://app.affine.pro';
  for (const order of ['del-paused', 'del-delayed', 'del-dropped']) {
    const indexedDB = createMemoryIdbFactory();
    const Bus = createBroadcastBus();
    const ios = [];
    const wait = [];
    class Hold extends Bus {
      postMessage(data) {
        if (data.blobsDeleted?.length && order === 'del-delayed') {
          wait.push(() => super.postMessage(data));
          return;
        }
        if (data.blobsDeleted?.length && order.endsWith('dropped')) return;
        super.postMessage(data);
      }
    }
    const openIo = async () => {
      let hooks;
      const cloud = createDesktopCloud(
        {
          indexedDB,
          BroadcastChannel: Hold,
          crypto: globalThis.crypto,
          setTimeout,
        },
        origin,
        null,
        async () => {},
        {
          openReplica: (_a, _b, _c, h) => {
            hooks = h;
          },
          closeReplica() {},
        }
      );
      const io = await cloud.openWorkspace(origin, 'u', 'ws', 'shell');
      ios.push(io);
      return [
        io,
        async (...ops) => {
          io.persist(ops, []);
          await hooks.flush();
        },
        () => hooks.flush(),
      ];
    };
    t.after(() => {
      for (const io of ios) io.close();
    });
    const [a, write, flush] = await openIo();
    const [b, peer] = await openIo();
    const data = Uint8Array.of(3, 2, 1);
    const fg = {
      blobKey: 'x',
      data,
      mime: 'image/png',
      blobSync: 'uploaded',
    };
    const del = { blobKey: 'x', removed: true };
    await peer(fg);
    await peer(del);
    indexedDB.failNextWriteTransaction(
      new DOMException('quota', 'QuotaExceededError')
    );
    await write(fg, { docId: 'd', bin: Uint8Array.of(4, 5), local: true });
    assert.equal(a.storageFailed(), true);
    assert.equal(await b.readBlob('x'), null);
    for (const deliver of wait) deliver();
    await flush();
    assert.deepEqual(await b.readBlob('x'), data);
  }
});

void test('replica catalog and document receipts follow actual IndexedDB commits', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const indexedDB = createMemoryIdbFactory();
  const options = {
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'workspace',
    account: { origin: PEER, userId: 'alex' },
    desktopReplica: true,
    indexedDB,
    BroadcastChannelImpl: createBroadcastBus(),
  };
  const cloud = createDesktopCloud(
    { indexedDB, crypto: globalThis.crypto, setTimeout },
    PEER,
    null,
    async () => {}
  );
  const replica = await cloud.openWorkspace(PEER, 'alex', options.id);
  const inspection = createIdbWorkspaceStorage(options);
  t.after(() => {
    replica.close();
    inspection.close();
  });
  await inspection.open();
  const bytes = Uint8Array.of(1, 2, 3);
  indexedDB.failNextWriteTransaction(
    new DOMException('No space', 'QuotaExceededError')
  );
  replica.persist([
    { docId: 'dirty', writeSeq: 1, bin: bytes, local: true },
    { docId: 'clean', catalogAt: 300, catalogTicket: 2, bin: bytes },
  ]);
  await replica.flushWrites();
  assert.equal(replica.storageFailed(), true);
  assert.equal(replica.hasPendingStorage(), true);
  assert.deepEqual(replica.takeCatalogResults(), []);
  assert.deepEqual(replica.takeStorageEvents(), [['dirty', 1, null, false]]);
  assert.deepEqual([...(await inspection.readDesktopReplica()).pulled], []);
  assert.deepEqual(
    (await inspection.readDesktopDocs(['clean', 'dirty'])).map(d => d.frames),
    [[], []]
  );

  replica.cancelCatalog(2);
  replica.persist([
    { invalidateAll: true, invalidateCatalog: [], catalogTicket: 3 },
  ]);
  await replica.flushWrites();
  assert.equal(replica.storageFailed(), false);
  assert.equal(replica.hasPendingStorage(), false);
  assert.deepEqual(replica.takeCatalogResults(), [
    [2, false],
    [3, true],
  ]);
  const [[id, seq, writer, committed]] = replica.takeStorageEvents();
  assert.equal(id, 'dirty');
  assert.equal(seq, 1);
  assert.equal(committed, true);
  assert.equal(writer[1], 1);
  assert.deepEqual((await inspection.readDesktopDocs(['dirty']))[0].writes, [
    writer,
  ]);
  assert.deepEqual([...(await inspection.readDesktopReplica()).pulled], []);

  replica.persist([
    { docId: 'clean', catalogAt: 320, catalogTicket: 4, bin: bytes },
  ]);
  await replica.flushWrites();
  assert.deepEqual(replica.takeCatalogResults(), [[4, true]]);
  assert.deepEqual(
    [...(await inspection.readDesktopReplica()).pulled],
    [['clean', 320]]
  );
  const restarted = await cloud.openWorkspace(PEER, 'alex', options.id);
  t.after(() => restarted.close());
  assert.deepEqual(restarted.pulledClocks(), [['clean', 320]]);
  assert.deepEqual((await restarted.loadDoc('clean'))[0], [bytes]);
});

void test('a cross-tab commit changes the revision of an in-progress copy without a broadcast', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const indexedDB = createMemoryIdbFactory();
  const BroadcastChannel = class {
    addEventListener() {}
    removeEventListener() {}
    postMessage() {}
    close() {}
  };
  const cloud = createDesktopCloud(
    { indexedDB, BroadcastChannel, crypto: globalThis.crypto, setTimeout },
    PEER,
    null,
    async () => {}
  );
  const a = await cloud.openWorkspace(PEER, 'alex', 'copy');
  const b = await cloud.openWorkspace(PEER, 'alex', 'copy');
  t.after(() => {
    a.close();
    b.close();
  });
  const pages = Array.from({ length: 17 }, (_, index) => 'p' + index);
  b.persist(pages.map(docId => ({ docId, bin: Uint8Array.of(1) })));
  await b.flushWrites();
  const revision = await a.desktopRevision();
  const first = await a.loadDocs(pages.slice(0, 16));
  b.persist([
    { docId: pages[0], delete: true },
    { docId: pages[16], bin: Uint8Array.of(2) },
  ]);
  await b.flushWrites();
  const last = await a.loadDocs(pages.slice(16));
  assert.equal(first[0][0].length, 1);
  assert.equal(last[0][0].length, 2);
  assert.ok((await a.desktopRevision()) > revision);
  assert.deepEqual(a.changedDocs(), []);
});

void test('desktop replica drops an old A read after a newer A read and a close', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const indexedDB = createMemoryIdbFactory();
  const space = {
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'reordered',
    account: { origin: PEER, userId: 'alex' },
    indexedDB,
  };
  const storage = createIdbWorkspaceStorage(space);
  const db = await storage.open();
  t.after(() => storage.close());
  await storage.writeDocOpsNow([
    { docId: 'a', bin: Uint8Array.of(1) },
    { docId: 'b', bin: Uint8Array.of(2) },
  ]);

  const wrapped = {
    open(name, version) {
      if (name !== db.name) return indexedDB.open(name, version);
      const req = { result: db };
      queueMicrotask(() => req.onsuccess?.({ target: req }));
      return req;
    },
  };
  let nextRead;
  const transaction = db.transaction.bind(db);
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readonly' || !nextRead) return tx;
    const barrier = nextRead;
    nextRead = undefined;
    let complete;
    Object.defineProperty(tx, 'oncomplete', {
      get: () => event => barrier.resolve(() => complete(event)),
      set: callback => {
        complete = callback;
      },
    });
    return tx;
  });

  const cloud = createDesktopCloud(
    { indexedDB: wrapped, crypto: globalThis.crypto, setTimeout },
    PEER,
    null,
    async () => {}
  );
  const replica = await cloud.openWorkspace(PEER, 'alex', space.id);
  t.after(() => replica.close());
  const start = async id => {
    nextRead = Promise.withResolvers();
    const { promise } = nextRead;
    const result = replica.loadDoc(id);
    return { result, finish: await promise };
  };
  const a1 = await start('a');
  const b = await start('b');
  replica.persist([
    { docId: 'a', bin: Uint8Array.of(3), local: true, writeSeq: 1 },
  ]);
  await replica.flushWrites();
  const a2 = await start('a');
  a2.finish();
  const [frames, writers] = await a2.result;
  assert.deepEqual(frames, [Uint8Array.of(1), Uint8Array.of(3)]);
  assert.equal(writers.length, 1);
  b.finish();
  assert.deepEqual((await b.result)[0], [Uint8Array.of(2)]);
  a1.finish();
  assert.equal(await a1.result, null);

  const a3 = await start('a');
  replica.close();
  a3.finish();
  assert.equal(await a3.result, null);
});

void test('a local commit invalidates an older marker scan before its exact acknowledgement', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const indexedDB = createMemoryIdbFactory();
  const options = {
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'delayed-marker-scan',
    account: { origin: PEER, userId: 'alex' },
    indexedDB,
  };
  const storage = createIdbWorkspaceStorage(options);
  const db = await storage.open();
  const wrapped = {
    open() {
      const request = { result: db };
      queueMicrotask(() => request.onsuccess?.({ target: request }));
      return request;
    },
  };
  const cloud = createDesktopCloud(
    { indexedDB: wrapped, crypto: globalThis.crypto, setTimeout },
    PEER,
    null,
    async () => {}
  );
  const replica = await cloud.openWorkspace(PEER, 'alex', options.id);
  t.after(() => {
    replica.close();
    storage.close();
  });

  const scanRevision = replica.docsRevision();
  const oldScan = replica.scanDocMarkers();
  const heldScan = Promise.withResolvers();
  const result = oldScan.then(async rows => {
    await heldScan.promise;
    return rows;
  });
  await oldScan;
  replica.persist([
    { docId: 'page', bin: Uint8Array.of(7), local: true, writeSeq: 1 },
  ]);
  await replica.flushWrites();
  const [[id, seq, version, committed]] = replica.takeStorageEvents();
  assert.deepEqual([id, seq, committed], ['page', 1, true]);
  heldScan.resolve();
  assert.deepEqual(await result, []);
  assert.notEqual(replica.docsRevision(), scanRevision);
  assert.deepEqual(await replica.scanDocMarkers(), [
    ['page', [version], [], false],
  ]);

  replica.persist([], [['page', [version]]]);
  await replica.flushWrites();
  assert.deepEqual(await replica.scanDocMarkers(), []);
});

void test('a follower with a stale pending scan reads the confirmed tombstone', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const cloud = createDesktopCloud(
    {
      indexedDB: createMemoryIdbFactory(),
      crypto: globalThis.crypto,
      setTimeout,
    },
    PEER,
    null,
    async () => {}
  );
  const openReplica = () => cloud.openWorkspace(PEER, 'alex', 'tombstone-race');
  const writer = await openReplica();
  t.after(() => writer.close());
  writer.persist([{ docId: 'page', bin: Uint8Array.of(7), local: true }]);
  await writer.flushWrites();
  const follower = await openReplica();
  t.after(() => follower.close());
  assert.deepEqual(follower.unpushedDocs(), ['page']);

  writer.persist([{ docId: 'page', delete: true }]);
  await writer.flushWrites();
  const [, , deletes] = await writer.loadDoc('page');
  assert.equal(deletes.length, 1);
  writer.persist([], [], [['page', deletes]]);
  await writer.flushWrites();

  assert.deepEqual(follower.unpushedDocs(), ['page']);
  assert.deepEqual(await follower.loadDoc('page'), [[], [], [], true]);
  assert.deepEqual(await follower.scanDocMarkers(), [['page', [], [], true]]);
});

void test('a remote-only page and its attachment can join a stable 17-page copy', async t => {
  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const indexedDB = createMemoryIdbFactory();
  const cloud = createDesktopCloud(
    { indexedDB, crypto: globalThis.crypto, setTimeout },
    PEER,
    null,
    async () => {}
  );
  const replica = await cloud.openWorkspace(
    PEER,
    'alex',
    'copy-with-remote-page'
  );
  t.after(() => replica.close());
  const ids = Array.from({ length: 17 }, (_, index) => 'page-' + index);
  const remoteId = ids[16];
  const bytes = Uint8Array.of(7);
  const attachment = Uint8Array.of(8, 9);
  replica.persist(ids.slice(0, 16).map(docId => ({ docId, bin: bytes })));
  await replica.flushWrites();
  assert.deepEqual((await replica.loadDocs([remoteId]))[0][0], []);
  const incompleteRevision = await replica.desktopRevision();

  replica.persist([
    { docId: remoteId, bin: bytes, catalogAt: 300, catalogTicket: 1 },
  ]);
  await replica.flushWrites();
  assert.deepEqual(replica.takeCatalogResults(), [[1, true]]);
  const revision = await replica.desktopRevision();
  assert.ok(revision > incompleteRevision);

  const first = await replica.loadDocs(ids.slice(0, 16));
  const last = await replica.loadDocs([remoteId]);
  assert.equal(await replica.desktopRevision(), revision);
  const copied = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'copied-workspace',
    indexedDB,
  });
  t.after(() => copied.close());
  const db = await copied.open();
  const open = indexedDB.open.bind(indexedDB);
  t.mock.method(indexedDB, 'open', (name, version) => {
    if (name !== db.name) return open(name, version);
    const request = { result: db };
    queueMicrotask(() => request.onsuccess?.({ target: request }));
    return request;
  });
  const transaction = db.transaction.bind(db);
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    // The real browser commits the copy when all of its queued writes finish.
    if (mode === 'readwrite') queueMicrotask(() => tx.commit());
    return tx;
  });
  const pages = [...first, ...last].map(([frames], index) => [
    ids[index],
    frames[0],
  ]);
  await cloud.localCopy.persist(
    'copied-workspace',
    [['copied-workspace', bytes], ...pages],
    [['remote-only-attachment', 'text/plain', attachment]]
  );
  assert.deepEqual((await copied.getDocRaw(remoteId)).snapshot, bytes);
  assert.deepEqual(
    (await copied.getBlob('remote-only-attachment')).data,
    attachment
  );
  assert.equal((await copied.listDocIds()).length, 18);
});

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { openDesktopStore } from '../desktop/start.js';
import { bootWebHost, flushBeforeNavigation } from '../src/host.js';
import {
  addLocalWorkspaceId,
  canonicalizeOrigin,
  createIdbV1ReadonlyReader,
  createIdbWorkspaceStorage,
  createPendingWriteFlusher,
  createReplicatorLease,
  formatAccountScope,
  formatIdbChannelName,
  formatIdbName,
  formatReplicatorLockName,
  getLocalWorkspaceIds,
  getWebPreference,
  IDB_SCHEMA_VERSION,
  IDB_STORE_NAMES,
  LOCAL_WORKSPACE_CHANGED_CHANNEL,
  LOCAL_WORKSPACE_LOCAL_STORAGE_KEY,
  openWorkspaceIdb,
  removeLocalWorkspaceId,
  setWebPreference,
  V1_CONST_TIMESTAMP,
} from '../src/idb-storage.js';
import {
  createBroadcastBus,
  createMemoryIdbFactory,
  createMemoryStorage,
} from './memory-idb.mjs';

function createIdbTestFactory() {
  return globalThis.indexedDB ?? createMemoryIdbFactory();
}

function mockBroadcastChannel(t) {
  const original = globalThis.BroadcastChannel;
  globalThis.BroadcastChannel = createBroadcastBus();
  t.after(() => {
    globalThis.BroadcastChannel = original;
  });
}

void test('a blocked workspace open rejects and closes a database that arrives later', async t => {
  const request = {};
  const close = t.mock.fn();
  const opened = openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'blocked' },
    { indexedDB: { open: () => request } }
  );
  request.onblocked();
  await assert.rejects(opened, {
    message: 'IndexedDB open blocked for local:workspace:blocked',
  });
  request.result = { close };
  request.onsuccess();
  assert.equal(close.mock.callCount(), 1);
});

void test('IDB v3 schema freezes at version 3 with all 12 0.27.5 objectStores and indexes', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-schema',
    indexedDB: idb,
    BroadcastChannelImpl,
  });

  assert.equal(
    formatIdbName({ flavour: 'local', type: 'workspace', id: 'ws-schema' }),
    'local:workspace:ws-schema'
  );
  assert.equal(
    formatIdbChannelName('local:workspace:ws-schema'),
    'idb:local:workspace:ws-schema'
  );
  assert.equal(IDB_SCHEMA_VERSION, 3);
  assert.equal(IDB_STORE_NAMES.length, 12);

  const db = await storage.open();
  assert.equal(db.version, 3);
  for (const storeName of IDB_STORE_NAMES) {
    assert.ok(
      db.objectStoreNames.contains(storeName),
      `missing 0.27.5 objectStore: ${storeName}`
    );
  }

  const meta = idb.getMeta('local:workspace:ws-schema');
  assert.deepEqual(
    [...meta.stores.get('snapshots').indexes.keys()],
    ['updatedAt']
  );
  assert.deepEqual([...meta.stores.get('updates').indexes.keys()], ['docId']);
  assert.deepEqual(
    [...meta.stores.get('clocks').indexes.keys()],
    ['timestamp']
  );
  assert.deepEqual([...meta.stores.get('peerClocks').indexes.keys()], ['peer']);
  assert.deepEqual([...meta.stores.get('blobSync').indexes.keys()], ['peer']);
  assert.deepEqual(
    [...meta.stores.get('indexerRecords').indexes.keys()],
    ['table', 'id']
  );
  assert.deepEqual(
    [...meta.stores.get('invertedIndex').indexes.keys()],
    ['key', 'nid']
  );

  storage.close();
});

function testMergeFrames(frames) {
  const decoder = new TextDecoder();
  const encoder = new TextEncoder();
  return encoder.encode(frames.map(f => decoder.decode(f)).join(''));
}

void test('pre-populated 0.27.5 data opens offline, persists 1-char edit, syncs peer clocks, and broadcasts across tabs', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  let fakeNow = 1_750_000_000_000;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const tabA = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-0275',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => ++fakeNow,
    mergeUpdates: testMergeFrames,
  });
  const tabB = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-0275',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => ++fakeNow,
    mergeUpdates: testMergeFrames,
  });
  const rawOnlyTab = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-0275',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => ++fakeNow,
  });

  // Seed realistic 0.27.5 snapshot + blob + peer clock before opening offline.
  const db = await tabA.open();
  const seedTx = db.transaction(
    ['snapshots', 'clocks', 'blobs', 'blobData'],
    'readwrite'
  );
  seedTx.objectStore('snapshots').put({
    docId: 'doc-1',
    bin: encoder.encode('Hello'),
    createdAt: new Date(1_740_000_000_000),
    updatedAt: new Date(1_740_000_000_500),
  });
  seedTx.objectStore('clocks').put({
    docId: 'doc-1',
    timestamp: new Date(1_740_000_000_500),
  });
  seedTx.objectStore('blobs').put({
    key: 'blob-cover',
    mime: 'image/png',
    size: 4,
    createdAt: new Date(1_740_000_000_500),
    deletedAt: null,
  });
  seedTx.objectStore('blobData').put({
    key: 'blob-cover',
    data: new Uint8Array([137, 80, 78, 71]),
  });
  await new Promise((resolve, reject) => {
    seedTx.oncomplete = resolve;
    seedTx.onabort = reject;
    seedTx.commit();
  });

  await tabB.open();
  const tabBReceived = [];
  const unsub = tabB.subscribeDocUpdate((update, origin) => {
    tabBReceived.push({ update, origin });
  });

  // Offline open original document.
  const initialDoc = await tabA.getDoc('doc-1');
  assert.equal(decoder.decode(initialDoc.bin), 'Hello');
  const blob = await tabA.getBlob('blob-cover');
  assert.equal(blob.mime, 'image/png');
  assert.deepEqual([...blob.data], [137, 80, 78, 71]);

  // Append 1-character CRDT edit and persist to same-origin IDB.
  const pushed = await tabA.pushDocUpdate(
    { docId: 'doc-1', bin: encoder.encode('!') },
    'local-editor'
  );
  assert.ok(pushed.timestamp.getTime() > 1_740_000_000_500);

  // Cross-tab BroadcastChannel('idb:local:workspace:ws-0275') delivers update to Tab B.
  assert.equal(tabBReceived.length, 1);
  assert.equal(tabBReceived[0].origin, 'local-editor');
  assert.equal(tabBReceived[0].update.docId, 'doc-1');
  assert.equal(decoder.decode(tabBReceived[0].update.bin), '!');

  // Simulate cloud sync push & indexer sync clocks.
  await tabA.setPeerPushedClock('cloud', {
    docId: 'doc-1',
    timestamp: pushed.timestamp,
  });
  await tabA.setPeerRemoteClock('cloud', {
    docId: 'doc-1',
    timestamp: pushed.timestamp,
  });
  await tabA.setPeerPulledRemoteClock('cloud', {
    docId: 'doc-1',
    timestamp: pushed.timestamp,
  });
  await tabA.setBlobUploadedAt('cloud', 'blob-cover', pushed.timestamp);
  await tabA.setDocIndexedClock({
    docId: 'doc-1',
    timestamp: pushed.timestamp,
    indexerVersion: 2,
  });

  // Without mergeUpdates, getDoc must throw instead of raw-concatenating CRDT frames;
  // getDocRaw returns raw ordered frames for Rust y-octo to apply safely.
  await assert.rejects(() => rawOnlyTab.getDoc('doc-1'), TypeError);
  const rawFrames = await rawOnlyTab.getDocRaw('doc-1');
  assert.equal(decoder.decode(rawFrames.snapshot), 'Hello');
  assert.deepEqual(
    rawFrames.updates.map(u => decoder.decode(u)),
    ['!']
  );

  // Concurrent write during async mergeUpdates must NOT be overwritten/dropped by compact: true.
  let releaseMerge;
  const mergeBarrier = new Promise(resolve => {
    releaseMerge = resolve;
  });
  const compactPromise = tabB.getDoc('doc-1', {
    compact: true,
    mergeUpdates: async frames => {
      await mergeBarrier;
      return testMergeFrames(frames);
    },
  });
  // While compact read->merge is in flight, mutate snapshot concurrently.
  const concurrentDb = await tabA.open();
  const concTx = concurrentDb.transaction('snapshots', 'readwrite');
  concTx.objectStore('snapshots').put({
    docId: 'doc-1',
    bin: encoder.encode('Hello-concurrent'),
    createdAt: new Date(1_740_000_000_000),
    updatedAt: new Date(1_740_000_001_000),
  });
  await new Promise((resolve, reject) => {
    concTx.oncomplete = resolve;
    concTx.onabort = reject;
    concTx.commit();
  });
  releaseMerge();
  const staleRead = await compactPromise;
  assert.equal(decoder.decode(staleRead.bin), 'Hello!');
  // Concurrent snapshot and pending '!' update must both remain intact.
  const afterRace = await rawOnlyTab.getDocRaw('doc-1');
  assert.equal(decoder.decode(afterRace.snapshot), 'Hello-concurrent');
  assert.deepEqual(
    afterRace.updates.map(u => decoder.decode(u)),
    ['!']
  );

  // Tab B reads back merged document with clean compaction and sync clocks consistently.
  const readBack = await tabB.getDoc('doc-1', { compact: true });
  assert.equal(decoder.decode(readBack.bin), 'Hello-concurrent!');
  assert.equal(
    (await tabB.getPeerPushedClock('cloud', 'doc-1')).timestamp.getTime(),
    pushed.timestamp.getTime()
  );
  assert.equal(
    (await tabB.getBlobUploadedAt('cloud', 'blob-cover')).getTime(),
    pushed.timestamp.getTime()
  );
  assert.equal((await tabB.getDocIndexedClock('doc-1')).indexerVersion, 2);

  unsub();
  rawOnlyTab.close();
  tabA.close();
  tabB.close();
});

void test('V1 readonly fallback reads legacy affine-local docs and blobs without creating empty DBs', async () => {
  const idb = createMemoryIdbFactory();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  // When no V1 DB exists (even without indexedDB.databases()), reader aborts
  // upgrade, returns null, and creates zero empty DBs.
  const idbNoDatabases = { open: idb.open.bind(idb) };
  const emptyReader = createIdbV1ReadonlyReader({
    workspaceId: 'ws-missing',
    indexedDB: idbNoDatabases,
  });
  assert.equal(emptyReader.readonly, true);
  assert.equal(await emptyReader.getV1Doc('ws-missing'), null);
  assert.equal(await emptyReader.getV1Blob('b1'), null);
  assert.equal(idb.getMeta('affine-local'), undefined);
  assert.equal(idb.getMeta('ws-missing_blob'), undefined);

  // Seed legacy V1 doc DB ('affine-local') and blob DB ('ws-v1_blob').
  const docDb = await new Promise((resolve, reject) => {
    const req = idb.open('affine-local', 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore('workspace', { keyPath: 'id' });
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const docTx = docDb.transaction('workspace', 'readwrite');
  docTx.objectStore('workspace').put({
    id: 'ws-v1',
    updates: [
      { timestamp: 100, update: encoder.encode('V1-') },
      { timestamp: 200, update: encoder.encode('DOC') },
    ],
  });
  docTx.objectStore('workspace').put({
    id: 'page-subdoc-1',
    updates: [{ timestamp: 250, update: encoder.encode('SUBDOC') }],
  });
  docTx.objectStore('workspace').put({
    id: 'other-ws-subdoc',
    updates: [{ timestamp: 255, update: encoder.encode('OTHER-SUBDOC') }],
  });
  docTx.objectStore('workspace').put({
    id: 'db$ws-v1$page-1',
    updates: [{ timestamp: 300, update: encoder.encode('PAGE') }],
  });
  docTx.objectStore('workspace').put({
    id: 'userdata$u1$ws-v1',
    updates: [{ timestamp: 301, update: encoder.encode('USER') }],
  });
  docTx.objectStore('workspace').put({
    id: 'userdata$u1$ws-v1$doc-9',
    updates: [{ timestamp: 302, update: encoder.encode('USER-DOC') }],
  });
  docTx.objectStore('workspace').put({
    id: 'other-ws',
    updates: [{ timestamp: 400, update: encoder.encode('OTHER') }],
  });
  await new Promise((resolve, reject) => {
    docTx.oncomplete = resolve;
    docTx.onabort = reject;
    docTx.commit();
  });

  const blobDb = await new Promise((resolve, reject) => {
    const req = idb.open('ws-v1_blob', 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore('blob');
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const blobTx = blobDb.transaction('blob', 'readwrite');
  blobTx.objectStore('blob').put(new Uint8Array([1, 2, 3]).buffer, 'img-1');
  await new Promise((resolve, reject) => {
    blobTx.oncomplete = resolve;
    blobTx.onabort = reject;
    blobTx.commit();
  });

  const v1RawOnly = createIdbV1ReadonlyReader({
    workspaceId: 'ws-v1',
    indexedDB: idb,
  });
  await assert.rejects(() => v1RawOnly.getV1Doc('ws-v1'), TypeError);
  const v1Raw = await v1RawOnly.getV1DocRaw('ws-v1');
  assert.deepEqual(
    v1Raw.updates.map(u => decoder.decode(u)),
    ['V1-', 'DOC']
  );

  const v1 = createIdbV1ReadonlyReader({
    workspaceId: 'ws-v1',
    indexedDB: idb,
    mergeUpdates: testMergeFrames,
  });
  const rootDoc = await v1.getV1Doc('ws-v1');
  assert.equal(decoder.decode(rootDoc.bin), 'V1-DOC');
  assert.equal(rootDoc.timestamp.getTime(), V1_CONST_TIMESTAMP.getTime());
  assert.deepEqual(
    await v1.listV1DocIds({
      extractSubdocIds: rootUpdates => {
        assert.equal(rootUpdates.length, 2);
        return ['page-subdoc-1', 'missing-subdoc-999', 'ws-v1'];
      },
    }),
    [
      'ws-v1',
      'page-subdoc-1',
      'db$ws-v1$page-1',
      'userdata$u1$ws-v1',
      'userdata$u1$ws-v1$doc-9',
    ]
  );
  const v1Blob = await v1.getV1Blob('img-1');
  assert.deepEqual([...v1Blob.data], [1, 2, 3]);
});

void test('Iron Rule F1: deleted workspace with leftover IDB has 0 resurrection and never calls indexedDB.databases()', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();

  // Both ws-keep and ws-deleted have populated IDB databases on disk.
  const keepStore = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-keep',
    indexedDB: idb,
    BroadcastChannelImpl,
  });
  const deletedStore = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-deleted',
    indexedDB: idb,
    BroadcastChannelImpl,
  });
  await keepStore.open();
  await deletedStore.open();

  // localStorage only lists ws-keep (ws-deleted was removed in 0.27.5).
  const localStorage = createMemoryStorage({
    [LOCAL_WORKSPACE_LOCAL_STORAGE_KEY]: JSON.stringify(['ws-keep']),
  });
  const peerChannel = new BroadcastChannelImpl(LOCAL_WORKSPACE_CHANGED_CHANNEL);
  const myChannel = new BroadcastChannelImpl(LOCAL_WORKSPACE_CHANGED_CHANNEL);
  const notifications = [];
  peerChannel.addEventListener('message', ev => notifications.push(ev.data));

  const listed = getLocalWorkspaceIds(localStorage);
  assert.deepEqual(listed, ['ws-keep']);
  assert.equal(
    idb.getDatabasesCallCount(),
    0,
    'local workspace enumeration must never call indexedDB.databases()'
  );

  addLocalWorkspaceId('ws-new', localStorage, myChannel);
  assert.deepEqual(getLocalWorkspaceIds(localStorage), ['ws-keep', 'ws-new']);
  removeLocalWorkspaceId('ws-keep', localStorage, myChannel);
  assert.deepEqual(getLocalWorkspaceIds(localStorage), ['ws-new']);
  assert.deepEqual(notifications, ['ws-new', 'ws-keep']);

  // Preferences helper reads/writes same-origin localStorage cleanly.
  setWebPreference('affine-theme', 'dark', localStorage);
  assert.equal(getWebPreference('affine-theme', localStorage), 'dark');
  setWebPreference('affine-theme', null, localStorage);
  assert.equal(getWebPreference('affine-theme', localStorage), null);

  // Missing storage or missing setItem/removeItem throws with zero broadcasts.
  const countBeforeNullWrites = notifications.length;
  assert.throws(() => addLocalWorkspaceId('ws-null', null, myChannel), {
    message: /localStorage\.setItem is unavailable/,
  });
  assert.throws(
    () =>
      removeLocalWorkspaceId(
        'ws-new',
        { getItem: () => '["ws-new"]' },
        myChannel
      ),
    { message: /localStorage\.setItem is unavailable/ }
  );
  assert.throws(() => setWebPreference('language', 'zh-Hant', null), {
    message: /localStorage\.setItem is unavailable/,
  });
  assert.throws(() => setWebPreference('language', null, { setItem() {} }), {
    message: /localStorage\.removeItem is unavailable/,
  });
  assert.equal(notifications.length, countBeforeNullWrites);
  assert.deepEqual(getLocalWorkspaceIds(null), []);

  peerChannel.close();
  myChannel.close();
  keepStore.close();
  deletedStore.close();
});

void test('real IDB flushBeforeNavigation retains buffered writes and aborts navigation on transaction failure, then succeeds on retry', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-flush',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => 1_760_000_000_000,
  });
  const flusher = createPendingWriteFlusher(storage);
  flusher.enqueue({
    docId: 'doc-unsaved',
    bin: encoder.encode('critical-edit'),
    origin: 'editor',
  });
  assert.equal(flusher.pendingCount(), 1);

  // Inject real IDB transaction abort/failure.
  idb.failNextWriteTransaction(new Error('QuotaExceededError'));
  const events = [];
  const aborted = await flushBeforeNavigation({
    pauseInput: () => events.push('pause'),
    flushPendingWrites: () => flusher.flush(),
    navigate: url => events.push(`nav:${url}`),
    resumeInput: () => events.push('resume'),
    targetUrl: '/sign-in',
  });

  assert.equal(aborted.navigated, false);
  assert.equal(aborted.reason, 'flush-rejected');
  assert.deepEqual(events, ['pause', 'resume']);
  assert.equal(
    flusher.pendingCount(),
    1,
    'failed IDB flush must retain pending CRDT writes in buffer'
  );
  assert.equal(await storage.getDoc('doc-unsaved'), null);

  // Retry without fault -> commits to IDB oncomplete, drains buffer, navigates.
  const retryEvents = [];
  const ok = await flushBeforeNavigation({
    pauseInput: () => retryEvents.push('pause'),
    flushPendingWrites: () => flusher.flush(),
    navigate: url => retryEvents.push(`nav:${url}`),
    resumeInput: () => retryEvents.push('resume'),
    targetUrl: '/sign-in',
  });

  assert.deepEqual(ok, { navigated: true });
  assert.deepEqual(retryEvents, ['pause', 'nav:/sign-in']);
  assert.equal(flusher.pendingCount(), 0);
  const persisted = await storage.getDoc('doc-unsaved');
  assert.equal(decoder.decode(persisted.bin), 'critical-edit');

  // Verify bootWebHost wires real IDB pendingWrites into navigateWithFlush.
  const assigned = [];
  const fakeIme = { readOnly: false, tabIndex: 0, blur() {} };
  const host = await bootWebHost({
    win: {
      navigator: { gpu: {} },
      location: {
        href: 'https://app.affine.pro/workspace/ws-flush/doc-unsaved',
        assign: url => assigned.push(url),
      },
      localStorage: createMemoryStorage({
        [LOCAL_WORKSPACE_LOCAL_STORAGE_KEY]: JSON.stringify(['ws-flush']),
      }),
    },
    doc: {
      createElement: () => ({ getContext: () => ({}) }),
      getElementById(id) {
        if (id === 'affine-build-manifest') {
          return {
            textContent: JSON.stringify({
              shellVersion: 'mobile-v1',
              buildHash: 'test-hash',
              appEntryJs: null,
              workers: {},
              fonts: {},
            }),
          };
        }
        if (id === 'ime') return fakeIme;
        return null;
      },
    },
    workspaceStorage: storage,
    BroadcastChannelImpl,
  });

  // Verify bootWebHost broadcasts and subscribes local workspace list changes.
  const peerListChannel = new BroadcastChannelImpl(
    LOCAL_WORKSPACE_CHANGED_CHANNEL
  );
  const peerNotices = [];
  peerListChannel.addEventListener('message', ev => peerNotices.push(ev.data));
  const hostNotices = [];
  const unsubHostList = host.subscribeLocalWorkspaceIds((ids, changedId) => {
    hostNotices.push({ ids, changedId });
  });
  host.setLocalWorkspaceIds(['ws-flush', 'ws-extra'], 'ws-extra');
  assert.deepEqual(peerNotices, ['ws-extra']);
  peerListChannel.postMessage('ws-peer');
  assert.equal(hostNotices.length, 1);
  assert.equal(hostNotices[0].changedId, 'ws-peer');
  assert.deepEqual(hostNotices[0].ids, ['ws-flush', 'ws-extra']);
  unsubHostList();
  peerListChannel.close();

  host.pendingWrites.enqueue({
    docId: 'doc-nav',
    bin: encoder.encode('nav-edit'),
  });
  const navRes = await host.navigateWithFlush('/sign-in');
  assert.deepEqual(navRes, { navigated: true });
  assert.deepEqual(assigned, ['/sign-in']);
  assert.equal(
    decoder.decode((await storage.getDoc('doc-nav')).bin),
    'nav-edit'
  );

  host.dispose();
});

void test('single-flight overlapping flush, compactDocWithMerged CAS, built-in Yjs v1 subdoc extractor, and attachWorkspace', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  let fakeNow = 1_770_000_000_000;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-r4',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => ++fakeNow,
  });

  // 1. Overlapping flush() + concurrent enqueue('c') persists all 3 items once each with 0 drops.
  const flusher = createPendingWriteFlusher(storage);
  flusher.enqueue({ docId: 'd-a', bin: encoder.encode('a') });
  flusher.enqueue({ docId: 'd-b', bin: encoder.encode('b') });
  const p1 = flusher.flush();
  const p2 = flusher.flush();
  flusher.enqueue({ docId: 'd-c', bin: encoder.encode('c') });
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.equal(r1.ok, true);
  assert.equal(r2.ok, true);
  assert.equal(flusher.pendingCount(), 0);
  assert.equal((await storage.getDocRaw('d-a')).updates.length, 1);
  assert.equal((await storage.getDocRaw('d-b')).updates.length, 1);
  assert.equal((await storage.getDocRaw('d-c')).updates.length, 1);

  // 2. compactDocWithMerged compacts when the snapshot it read is still stored, and skips otherwise.
  const beforeCompact = await storage.getDocRaw('d-a');
  const compacted = await storage.compactDocWithMerged({
    docId: 'd-a',
    mergedBin: encoder.encode('a-merged'),
    source: beforeCompact,
  });
  assert.equal(compacted.compacted, true);
  const afterCompact = await storage.getDocRaw('d-a');
  assert.equal(decoder.decode(afterCompact.snapshot), 'a-merged');
  assert.equal(afterCompact.updates.length, 0);
  const staleCompact = await storage.compactDocWithMerged({
    docId: 'd-a',
    mergedBin: encoder.encode('stale'),
    source: beforeCompact,
  });
  assert.equal(staleCompact.compacted, false);

  // 3. Built-in pure-JS Yjs v1 ContentDoc subdoc extractor discovers top-level subdoc GUID without external callback.
  const encStr = str => {
    const b = encoder.encode(str);
    return [b.byteLength, ...b];
  };
  const yjsV1Root = new Uint8Array([
    1, // numClients
    1, // numStructs
    1, // clientId
    0, // clock
    0x20 | 9, // hasParentSub | ContentDoc (tag=9)
    1, // hasParentYKey
    ...encStr('spaces'),
    ...encStr('page-1'),
    ...encStr('guid-page-1'),
    126, // lib0 null opts
    0, // empty DeleteSet (numDsClients = 0)
  ]);
  const v1Db = await new Promise((resolve, reject) => {
    const req = idb.open('affine-local', 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore('workspace', { keyPath: 'id' });
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const v1Tx = v1Db.transaction('workspace', 'readwrite');
  v1Tx.objectStore('workspace').put({
    id: 'ws-yjs-v1',
    updates: [{ timestamp: 1, update: yjsV1Root }],
  });
  v1Tx.objectStore('workspace').put({
    id: 'guid-page-1',
    updates: [{ timestamp: 2, update: encoder.encode('body') }],
  });
  await new Promise((resolve, reject) => {
    v1Tx.oncomplete = resolve;
    v1Tx.onabort = reject;
    v1Tx.commit();
  });
  const defaultV1 = createIdbV1ReadonlyReader({
    workspaceId: 'ws-yjs-v1',
    indexedDB: idb,
  });
  await assert.rejects(() => defaultV1.listV1DocIds(), TypeError);
  assert.deepEqual(
    await defaultV1.listV1DocIds({
      extractSubdocIds: () => ['guid-page-1'],
    }),
    ['ws-yjs-v1', 'guid-page-1']
  );

  // 4. bootWebHost unbound -> attachWorkspace dynamically binds storage & flusher.
  const host = await bootWebHost({
    win: {
      navigator: { gpu: {} },
      location: { href: 'https://app.affine.pro/', assign() {} },
    },
    doc: {
      createElement: () => ({ getContext: () => ({}) }),
      getElementById: id =>
        id === 'affine-build-manifest'
          ? {
              textContent: JSON.stringify({
                shellVersion: 'mobile-v1',
                buildHash: 'r4',
                appEntryJs: null,
                workers: {},
                fonts: {},
              }),
            }
          : null,
    },
    indexedDB: idb,
    BroadcastChannelImpl,
  });
  assert.equal(host.workspaceBound, false);
  host.attachWorkspace({
    peer: 'local',
    spaceType: 'workspace',
    spaceId: 'ws-dyn',
  });
  assert.equal(host.workspaceBound, true);
  assert.equal(host.workspaceStorage.dbName, 'local:workspace:ws-dyn');

  // attachWorkspace refuses to discard unflushed writes; switchWorkspace flushes first.
  host.pendingWrites.enqueue({ docId: 'doc-switch', bin: encoder.encode('s') });
  assert.throws(
    () =>
      host.attachWorkspace({
        peer: 'local',
        spaceType: 'workspace',
        spaceId: 'ws-dyn-2',
      }),
    /unflushed/
  );
  const prevStorage = host.workspaceStorage;
  await host.switchWorkspace({
    peer: 'local',
    spaceType: 'workspace',
    spaceId: 'ws-dyn-2',
  });
  assert.equal(host.workspaceStorage.dbName, 'local:workspace:ws-dyn-2');
  const prevCheck = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-dyn',
    indexedDB: idb,
    BroadcastChannelImpl,
  });
  assert.equal((await prevCheck.getDocRaw('doc-switch')).updates.length, 1);
  prevCheck.close();
  prevStorage.close();
  host.dispose();
  storage.close();
});

void test('listV1DocIds requires extractSubdocIds for non-empty rootUpdates, wires bootWebHost codecs, and matches 3/4-segment userdata keys', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  const encoder = new TextEncoder();
  const v1Db = await new Promise((resolve, reject) => {
    const req = idb.open('affine-local', 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore('workspace', { keyPath: 'id' });
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  const tx = v1Db.transaction('workspace', 'readwrite');
  tx.objectStore('workspace').put({
    id: 'ws',
    updates: [
      { timestamp: 1, update: encoder.encode('root-frame-1') },
      { timestamp: 2, update: encoder.encode('root-frame-2') },
    ],
  });
  for (const key of [
    'live-guid',
    'old-guid',
    'foreign-guid',
    'userdata$u$ws',
    'userdata$u$ws$fav',
    'userdata$u$ws$fav$extra',
    'userdata$u$other',
  ]) {
    tx.objectStore('workspace').put({
      id: key,
      updates: [{ timestamp: 10, update: encoder.encode(key) }],
    });
  }
  await new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = reject;
    tx.commit();
  });

  // Fail-fast when non-empty rootUpdates exist and no extractSubdocIds callback is configured.
  const unconfigured = createIdbV1ReadonlyReader({
    workspaceId: 'ws',
    indexedDB: idb,
  });
  await assert.rejects(() => unconfigured.listV1DocIds(), TypeError);

  // Injected extractSubdocIds discovers live subdocs and filters 3/4-segment userdata$ keys.
  const reader = createIdbV1ReadonlyReader({
    workspaceId: 'ws',
    indexedDB: idb,
    extractSubdocIds: rootUpdates => {
      assert.equal(rootUpdates.length, 2);
      return ['live-guid'];
    },
  });
  assert.deepEqual(await reader.listV1DocIds(), [
    'ws',
    'live-guid',
    'userdata$u$ws',
    'userdata$u$ws$fav',
  ]);

  // bootWebHost forwards env.mergeUpdates / env.extractSubdocIds and supports dynamic setCrdtCodecs().
  const host = await bootWebHost({
    win: {
      navigator: { gpu: {} },
      location: { href: 'https://app.affine.pro/', assign() {} },
    },
    doc: {
      createElement: () => ({ getContext: () => ({}) }),
      getElementById: id =>
        id === 'affine-build-manifest'
          ? {
              textContent: JSON.stringify({
                shellVersion: 'mobile-v1',
                buildHash: 'm5',
                appEntryJs: null,
                workers: {},
                fonts: {},
              }),
            }
          : null,
    },
    indexedDB: idb,
    BroadcastChannelImpl,
    space: { flavour: 'local', type: 'workspace', id: 'ws' },
  });
  await assert.rejects(() => host.v1Reader.listV1DocIds(), TypeError);
  host.setCrdtCodecs({
    mergeUpdates: testMergeFrames,
    extractSubdocIds: () => ['live-guid'],
  });
  assert.deepEqual(await host.v1Reader.listV1DocIds(), [
    'ws',
    'live-guid',
    'userdata$u$ws',
    'userdata$u$ws$fav',
  ]);
  host.dispose();
});

void test('empty flush microtask race and throwing post-commit update listener never drop or duplicate writes', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  let fakeNow = 1_780_000_000_000;
  const encoder = new TextEncoder();

  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-r5-flush',
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => ++fakeNow,
  });
  const flusher = createPendingWriteFlusher(storage);

  // 1. Empty flush() followed in same microtask turn by enqueue(B) + flushBeforeNavigation
  // must persist B before navigation callback runs.
  let navCheckPromise = null;
  await flusher.flush().then(async () => {
    flusher.enqueue({ docId: 'doc-b', bin: encoder.encode('b') });
    const navRes = await flushBeforeNavigation({
      pauseInput() {},
      resumeInput() {},
      flushPendingWrites: () => flusher.flush(),
      navigate: () => {
        navCheckPromise = storage.getDocRaw('doc-b');
      },
    });
    assert.equal(navRes.navigated, true);
  });
  const docBAtNav = await navCheckPromise;
  assert.equal(docBAtNav?.updates.length, 1);
  assert.equal(flusher.pendingCount(), 0);

  // 2. Throwing updateListener after IDB commit must NOT fail flush() or cause duplicate persistence on next flush.
  const unsubBad = storage.subscribeDocUpdate(() => {
    throw new Error('subscriber boom');
  });
  flusher.enqueue({ docId: 'doc-sub', bin: encoder.encode('once') });
  const r1 = await flusher.flush();
  assert.equal(r1.ok, true);
  assert.equal(flusher.pendingCount(), 0);
  unsubBad();
  const r2 = await flusher.flush();
  assert.equal(r2.ok, true);
  assert.equal((await storage.getDocRaw('doc-sub')).updates.length, 1);

  storage.close();
});

void test('idb-storage v3 schema stays 1:1 locked to packages/common/nbstore/src/impls/idb/schema.ts and read-only lookups never create empty databases', async () => {
  const { readFileSync } = await import('node:fs');
  const { fileURLToPath } = await import('node:url');
  const { resolve } = await import('node:path');
  const nbstoreSchemaPath = resolve(
    fileURLToPath(new URL('.', import.meta.url)),
    '../../../../common/nbstore/src/impls/idb/schema.ts'
  );
  const schemaSrc = readFileSync(nbstoreSchemaPath, 'utf8');

  const migMatch = schemaSrc.match(
    /const\s+migrations\s*:\s*Migrate\[\]\s*=\s*\[([^\]]+)\]/
  );
  assert.ok(migMatch, 'Must find migrations array in nbstore schema.ts');
  const migItems = migMatch[1]
    .split(',')
    .map(s => s.trim())
    .filter(Boolean);
  assert.equal(
    migItems.length,
    IDB_SCHEMA_VERSION,
    `Expected nbstore migrations length (${migItems.length}) === IDB_SCHEMA_VERSION (${IDB_SCHEMA_VERSION})`
  );

  const nbStores = new Map();
  const storeRegex =
    /(?:const\s+(\w+)\s*=\s*)?db\.createObjectStore\(\s*'([^']+)'(?:\s*,\s*\{([^}]*)\})?\s*\)/g;
  for (const m of schemaSrc.matchAll(storeRegex)) {
    const varName = m[1] || null;
    const storeName = m[2];
    const body = m[3] || '';
    let keyPath = null;
    const arrKp = body.match(/keyPath\s*:\s*\[([^\]]+)\]/);
    const strKp = body.match(/keyPath\s*:\s*'([^']+)'/);
    if (arrKp) {
      keyPath = arrKp[1]
        .split(',')
        .map(s => s.trim().replace(/^'|'$/g, ''))
        .filter(Boolean);
    } else if (strKp) {
      keyPath = strKp[1];
    }
    const autoIncMatch = body.match(/autoIncrement\s*:\s*(true|false)/);
    const autoIncrement = autoIncMatch ? autoIncMatch[1] === 'true' : false;
    nbStores.set(storeName, {
      varName,
      keyPath,
      autoIncrement,
      indexes: new Map(),
    });
  }
  const indexRegex =
    /(\w+)\.createIndex\(\s*'([^']+)'\s*,\s*(\[[^\]]+\]|'[^']+')\s*,\s*\{([^}]*)\}\s*\)/g;
  for (const m of schemaSrc.matchAll(indexRegex)) {
    const targetVar = m[1];
    const indexName = m[2];
    const rawKp = m[3].trim();
    const keyPath = rawKp.startsWith('[')
      ? rawKp
          .slice(1, -1)
          .split(',')
          .map(s => s.trim().replace(/^'|'$/g, ''))
          .filter(Boolean)
      : rawKp.replace(/^'|'$/g, '');
    const unique = /unique\s*:\s*true/.test(m[4]);
    const owner = [...nbStores.values()].find(s => s.varName === targetVar);
    assert.ok(
      owner,
      `Index ${indexName} owner variable ${targetVar} not found`
    );
    owner.indexes.set(indexName, { keyPath, unique });
  }

  assert.deepEqual([...nbStores.keys()].sort(), [...IDB_STORE_NAMES].sort());

  const idb = createMemoryIdbFactory();
  const verifyStorage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'schema-check',
    indexedDB: idb,
  });
  const liveDb = await verifyStorage.open();
  assert.equal(liveDb.version, IDB_SCHEMA_VERSION);
  const rawMeta = idb.getMeta('local:workspace:schema-check');
  for (const [storeName, expected] of nbStores.entries()) {
    const actual = rawMeta.stores.get(storeName);
    assert.ok(actual, `Missing store ${storeName} in idb-storage.js`);
    assert.deepEqual(
      actual.keyPath,
      expected.keyPath,
      `keyPath mismatch on ${storeName}`
    );
    assert.equal(
      actual.autoIncrement,
      expected.autoIncrement,
      `autoIncrement mismatch on ${storeName}`
    );
    assert.deepEqual(
      [...actual.indexes.keys()].sort(),
      [...expected.indexes.keys()].sort(),
      `index names mismatch on ${storeName}`
    );
    for (const [idxName, expIdx] of expected.indexes.entries()) {
      const actIdx = actual.indexes.get(idxName);
      assert.deepEqual(actIdx.keyPath, expIdx.keyPath);
      assert.equal(actIdx.unique, expIdx.unique);
    }
  }
  verifyStorage.close();

  // Navigating to an unknown/cloud workspace URL on bootWebHost + openDoc MUST NOT create an empty local IndexedDB.
  const freshIdb = createMemoryIdbFactory();
  const hostDoc = {
    createElement: () => ({
      getContext: type => (type === 'webgl2' ? {} : null),
    }),
    getElementById: id => {
      if (id === 'affine-build-manifest') {
        return {
          textContent: JSON.stringify({
            shellVersion: 'mobile-v1',
            shell_build_id: 'noidbcheck12',
            assetBaseUrl: '/mobile/',
            mainWasmJs: '/pkg/playground.js',
          }),
        };
      }
      if (id === 'app-canvas') {
        return {
          getContext: type => (type === 'webgl2' ? {} : null),
          addEventListener() {},
          removeEventListener() {},
        };
      }
      return null;
    },
    querySelectorAll: () => [],
  };
  let freedCount = 0;
  const host = await bootWebHost({
    win: {
      indexedDB: freshIdb,
      navigator: {},
      location: {
        href: 'https://app.affine.pro/workspace/cloud-ws-unregistered/doc-404',
        assign() {},
        replace() {},
      },
    },
    doc: hostDoc,
    importModule: async () => ({
      WasmLocalDocSession: class {
        free() {
          freedCount += 1;
        }
      },
      merge_updates_v1: u => u[0] || new Uint8Array(),
      extract_subdoc_ids: () => [],
    }),
  });
  const missingOpen = await host.openDoc('doc-404');
  assert.equal(missingOpen, null);
  assert.equal(freedCount, 1);
  assert.deepEqual(
    await freshIdb.databases(),
    [],
    'Read-only openDoc on non-existent workspace must create 0 IndexedDB databases'
  );
  host.dispose();

  // Same-origin dual-tab concurrent `?create=1` (`openDoc(..., { createIfMissing })`)
  // on an empty document persists ONLY ONE initialization update, converges both tabs
  // onto the single winning content, and stays identical across reload.
  const sharedRaceIdb = createMemoryIdbFactory();
  const sharedBus = createBroadcastBus();
  const seedWs = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-dual-create',
    indexedDB: sharedRaceIdb,
    BroadcastChannelImpl: sharedBus.BroadcastChannel,
  });
  await seedWs.open();
  seedWs.close();

  const tabAStorageBase = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-dual-create',
    indexedDB: sharedRaceIdb,
    BroadcastChannelImpl: sharedBus.BroadcastChannel,
    now: () => 1_700_000_000_000,
  });
  const tabBStorageBase = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-dual-create',
    indexedDB: sharedRaceIdb,
    BroadcastChannelImpl: sharedBus.BroadcastChannel,
    now: () => 1_700_000_000_000,
  });

  let bothEnteredRead = 0;
  let releaseBothReads;
  const bothReadsBarrier = new Promise(resolve => {
    releaseBothReads = resolve;
  });
  const wrapGatedStorage = base => ({
    ...base,
    async getDocRaw(docId) {
      const res = await base.getDocRaw(docId);
      if (docId === 'doc-race-1' && bothEnteredRead < 2) {
        bothEnteredRead += 1;
        if (bothEnteredRead === 2) {
          releaseBothReads();
        }
        await bothReadsBarrier;
      }
      return res;
    },
  });

  const raceSessions = [];
  class RaceFakeWasmSession {
    constructor(docId, clientId) {
      this.docId = docId;
      this.clientId = clientId;
      this.paragraphs = [];
      this.freed = 0;
      raceSessions.push(this);
    }
    initialize_page(title, firstParagraph) {
      const line = `${title}:${firstParagraph}`;
      this.paragraphs = [line];
      return new TextEncoder().encode(line);
    }
    apply_update_v1(bin) {
      this.paragraphs.push(new TextDecoder().decode(bin));
    }
    read_snapshot_json() {
      return JSON.stringify({ paragraphs: this.paragraphs });
    }
    free() {
      this.freed += 1;
    }
  }

  const makeRaceHost = storage =>
    bootWebHost({
      win: {
        indexedDB: sharedRaceIdb,
        navigator: {},
        location: {
          href: 'https://app.affine.pro/workspace/ws-dual-create/doc-race-1?create=1',
          assign() {},
          replace() {},
        },
      },
      doc: hostDoc,
      BroadcastChannelImpl: sharedBus.BroadcastChannel,
      workspaceStorage: wrapGatedStorage(storage),
      importModule: async () => ({
        WasmLocalDocSession: RaceFakeWasmSession,
        merge_updates_v1: u => u[0] || new Uint8Array(),
        extract_subdoc_ids: () => [],
      }),
    });

  const [tabAHost, tabBHost] = await Promise.all([
    makeRaceHost(tabAStorageBase),
    makeRaceHost(tabBStorageBase),
  ]);

  try {
    const [tabASession, tabBSession] = await Promise.all([
      tabAHost.openDoc('doc-race-1', {
        createIfMissing: { title: 'Title A', firstParagraph: 'Init A' },
      }),
      tabBHost.openDoc('doc-race-1', {
        createIfMissing: { title: 'Title B', firstParagraph: 'Init B' },
      }),
    ]);

    assert.ok(tabASession);
    assert.ok(tabBSession);
    const persistedRaceRaw = await tabAStorageBase.getDocRaw('doc-race-1');
    assert.ok(persistedRaceRaw);
    assert.equal(
      persistedRaceRaw.updates.length,
      1,
      'Concurrent createIfMissing across two tabs must persist exactly ONE initialization update'
    );
    const winningText = new TextDecoder().decode(persistedRaceRaw.updates[0]);
    assert.ok(
      winningText === 'Title A:Init A' || winningText === 'Title B:Init B'
    );
    assert.deepEqual(tabASession.getSnapshot().paragraphs, [winningText]);
    assert.deepEqual(tabBSession.getSnapshot().paragraphs, [winningText]);

    const reloadedAfterRace = await tabBHost.openDoc('doc-race-1');
    assert.deepEqual(reloadedAfterRace.getSnapshot().paragraphs, [winningText]);
  } finally {
    tabAHost.dispose();
    tabBHost.dispose();
    tabAStorageBase.close();
    tabBStorageBase.close();
  }
  assert.ok(raceSessions.every(s => s.freed === 1));
});

for (const replaced of [false, true]) {
  void test(`compactDocWithMerged ${replaced ? 'keeps all updates when a source key has new bytes' : 'deletes only the numeric and Date keys that it read'}`, async t => {
    const idb = createIdbTestFactory();
    const enc = new TextEncoder();
    const dec = new TextDecoder();
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: `ws-keycursor-${replaced}`,
      indexedDB: idb,
      BroadcastChannelImpl: createBroadcastBus(),
    });
    t.after(() => storage.close());

    // Put numeric and Date createdAt keys directly into the `updates` store.
    await storage.pushDocUpdate({ docId: 'd-other', bin: enc.encode('other') });
    const rawDb = await storage.open();
    const putUpdates = rows =>
      new Promise((resolve, reject) => {
        const tx = rawDb.transaction(['updates'], 'readwrite');
        for (const [createdAt, text] of rows) {
          tx.objectStore('updates').put({
            docId: 'd-k',
            createdAt,
            bin: enc.encode(text),
          });
        }
        tx.oncomplete = () => resolve(undefined);
        tx.onerror = () => reject(tx.error);
        tx.onabort = () => reject(tx.error);
        tx.commit();
      });
    await putUpdates([
      [999, 'num-read'],
      [new Date(1000), 'date-read'],
    ]);
    const source = await storage.getDocRaw('d-k');
    await putUpdates([
      [1001, 'num-late'],
      [new Date(998), 'date-late-below'],
    ]);
    if (replaced) await putUpdates([[999, 'num-replaced']]);

    const res = await storage.compactDocWithMerged({
      docId: 'd-k',
      mergedBin: enc.encode('merged-read'),
      source,
    });
    assert.deepEqual(res, { compacted: !replaced });

    const after = await storage.getDocRaw('d-k');
    const remaining = after.updates.map(u => dec.decode(u)).sort();
    if (replaced) {
      assert.equal(after.snapshot, null);
      assert.equal(await storage.getDocTimestamp('d-k'), null);
      assert.deepEqual(remaining, [
        'date-late-below',
        'date-read',
        'num-late',
        'num-replaced',
      ]);
    } else {
      assert.equal(dec.decode(after.snapshot), 'merged-read');
      assert.equal(after.snapshotUpdatedAt.getTime(), 1000);
      assert.equal(
        (await storage.getDocTimestamp('d-k')).timestamp.getTime(),
        1000
      );
      assert.deepEqual(remaining, ['date-late-below', 'num-late']);
    }

    const other = await storage.getDocRaw('d-other');
    assert.equal(other.updates.length, 1);
    assert.equal(dec.decode(other.updates[0]), 'other');
  });
}

for (const recreated of [false, true]) {
  void test(`compaction rejects the source ${recreated ? 'after deletion and recreation' : 'after deletion'}`, async t => {
    const idb = createIdbTestFactory();
    const workspaceId = `ws-compact-deleted-${recreated}`;
    const connect = () =>
      createIdbWorkspaceStorage({
        flavour: 'local',
        type: 'workspace',
        id: workspaceId,
        indexedDB: idb,
        BroadcastChannelImpl: createBroadcastBus(),
        now: () => 1_000,
      });
    const a = connect();
    const b = connect();
    t.after(() => {
      a.close();
      b.close();
    });
    const docId = 'doc';
    const frame = value => ({ docId, bin: Uint8Array.of(value) });
    await a.pushDocUpdate(frame(9));
    const source = await a.getDocRaw(docId);
    assert.equal(source.snapshot, null);
    assert.deepEqual(source.updates, [Uint8Array.of(9)]);

    await b.deleteDoc(docId);
    assert.equal(await b.getDocRaw(docId), null);
    if (recreated) await b.pushDocUpdate(frame(10));
    const before = await b.getDocRaw(docId);
    const timestamps = await b.getDocTimestamps();
    assert.deepEqual(
      await a.compactDocWithMerged({
        docId,
        mergedBin: Uint8Array.of(9),
        source,
      }),
      { compacted: false }
    );
    assert.deepEqual(await b.getDocRaw(docId), before);
    assert.deepEqual(await b.getDocTimestamps(), timestamps);
    if (recreated) {
      assert.equal(before.snapshot, null);
      assert.deepEqual(before.updates, [Uint8Array.of(10)]);
    } else {
      assert.equal(before, null);
      assert.deepEqual(Object.keys(timestamps), []);
      assert.equal(await b.getDocTimestamp(docId), null);
      mockBroadcastChannel(t);
      const desktop = await openDesktopStore([workspaceId], {
        indexedDB: idb,
      });
      assert.deepEqual(desktop.docIds(workspaceId), []);
    }
  });
}

void test('an update that another connection writes between two compactions survives, and the clock only goes up', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  const connect = async () => {
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-compact-race',
      indexedDB: idb,
      BroadcastChannelImpl,
      now: () => 1_000,
    });
    await storage.open();
    return storage;
  };
  // `b` opens before `a` writes and reads nothing of `d`.
  const [a, b] = [await connect(), await connect()];
  const frame = byte => ({ docId: 'd', bin: Uint8Array.of(byte) });
  const clocks = [];
  const noteClock = async () =>
    clocks.push(
      (await (await connect()).getDocTimestamp('d')).timestamp.getTime()
    );

  await a.writeDocOpsNow([frame(1), frame(2)]);
  await noteClock();
  await a.compactDocWithMerged({
    docId: 'd',
    mergedBin: Uint8Array.of(1, 2),
    source: await a.getDocRaw('d'),
  });
  const compacted = await a.getDocRaw('d');
  await b.writeDocOpsNow([frame(3)]);
  await noteClock();
  const second = await a.compactDocWithMerged({
    docId: 'd',
    mergedBin: Uint8Array.of(1, 2),
    source: compacted,
  });
  assert.equal(second.compacted, true);
  await b.writeDocOpsNow([frame(4)]);
  await noteClock();

  const raw = await (await connect()).getDocRaw('d');
  assert.deepEqual([...raw.snapshot], [1, 2]);
  assert.deepEqual(
    raw.updates.map(bin => [...bin]),
    [[3], [4]]
  );
  assert.deepEqual(clocks, [1_001, 1_002, 1_003]);
  assert.deepEqual(
    raw.updateTimes.map(t => t.getTime()),
    [1_002, 1_003]
  );
});

void test('a connection that writes right after another connection of the page compacted, with no task in between, writes after it', async () => {
  const idb = createMemoryIdbFactory();
  // A channel that never delivers: only the page-wide times can tell `b`.
  const silent = class {
    postMessage() {}
    addEventListener() {}
    removeEventListener() {}
    close() {}
  };
  const connect = async () => {
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-same-page',
      indexedDB: idb,
      BroadcastChannelImpl: silent,
      now: () => 1_000,
    });
    await storage.open();
    return storage;
  };
  const [a, b] = [await connect(), await connect()];
  const frame = byte => ({ docId: 'd', bin: Uint8Array.of(byte) });
  await a.writeDocOpsNow([frame(1), frame(2)]);
  await a.compactDocWithMerged({
    docId: 'd',
    mergedBin: Uint8Array.of(1, 2),
    source: await a.getDocRaw('d'),
  });
  await b.writeDocOpsNow([frame(3)]);
  const raw = await b.getDocRaw('d');
  assert.deepEqual(
    raw.updateTimes.map(t => t.getTime()),
    [1_002]
  );
  assert.deepEqual(
    Object.entries(await a.getDocTimestamps(new Date(1_001))).map(
      ([docId, ts]) => [docId, ts.getTime()]
    ),
    [['d', 1_002]]
  );
});

void test('getDocTimestamps gives each document the newest of its clock, snapshot time, and update keys', async () => {
  const idb = createMemoryIdbFactory();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-newest',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
  });
  await storage.open();
  const rawDb = await new Promise((resolve, reject) => {
    const req = idb.open(
      formatIdbName({ flavour: 'local', type: 'workspace', id: 'ws-newest' }),
      IDB_SCHEMA_VERSION
    );
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  await new Promise((resolve, reject) => {
    const tx = rawDb.transaction(
      ['clocks', 'snapshots', 'updates'],
      'readwrite'
    );
    const bin = Uint8Array.of(1);
    tx.objectStore('clocks').put({ docId: 'clock', timestamp: new Date(30) });
    tx.objectStore('updates').put({
      docId: 'clock',
      createdAt: new Date(10),
      bin,
    });
    tx.objectStore('clocks').put({ docId: 'update', timestamp: new Date(10) });
    tx.objectStore('updates').put({
      docId: 'update',
      createdAt: new Date(40),
      bin,
    });
    tx.objectStore('snapshots').put({
      docId: 'snapshot',
      bin,
      createdAt: new Date(5),
      updatedAt: new Date(50),
    });
    tx.objectStore('updates').put({
      docId: 'old',
      createdAt: new Date(20),
      bin,
    });
    tx.oncomplete = () => resolve(undefined);
    tx.onerror = () => reject(tx.error);
    tx.commit();
  });
  const times = await storage.getDocTimestamps(new Date(20));
  assert.deepEqual(
    Object.fromEntries(
      Object.entries(times).map(([docId, ts]) => [docId, ts.getTime()])
    ),
    { clock: 30, update: 40, snapshot: 50 }
  );
});

void test('getAllDocsRaw selects documents by time, reads ordered frames in one transaction, and remembers clocks', async t => {
  const options = {
    flavour: 'local',
    type: 'workspace',
    id: 'ws-all-raw',
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1,
  };
  const reader = createIdbWorkspaceStorage(options);
  const writer = createIdbWorkspaceStorage(options);
  t.after(() => {
    reader.close();
    writer.close();
  });
  const db = await reader.open();
  await writer.open();
  const stores = ['clocks', 'snapshots', 'updates'];
  const tx = db.transaction(stores, 'readwrite');
  const seeded = new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = () => reject(tx.error);
  });
  const clocks = tx.objectStore('clocks');
  clocks.put({ docId: 'deleted', timestamp: new Date(100) });
  clocks.put({ docId: 'positive-clock', timestamp: new Date(5) });
  const snapshots = tx.objectStore('snapshots');
  snapshots.put({ docId: 'root', updatedAt: 1, bin: Uint8Array.of(1) });
  snapshots.put({ docId: 'empty', updatedAt: 1, bin: new Uint8Array() });
  for (const [docId, updatedAt, bin] of [
    ['negative-snapshot', -1, Uint8Array.of(7)],
    ['zero-snapshot', 0, Uint8Array.of(7)],
    ['positive-clock', 0, Uint8Array.of(7)],
    ['positive-update', 0, Uint8Array.of(7)],
    ['positive-empty-update', -1, Uint8Array.of(7)],
    ['positive-empty-snapshot', 5, new Uint8Array()],
    ['invalid-snapshot', Infinity, Uint8Array.of(7)],
  ]) {
    snapshots.put({ docId, updatedAt, bin });
  }
  const updates = tx.objectStore('updates');
  for (const [docId, createdAt, bin] of [
    ['root', 30, Uint8Array.of(5)],
    ['root', 20, Uint8Array.of(3)],
    ['child', 1, Uint8Array.of(6).buffer],
    ['root', new Date(10), Uint8Array.of(2)],
    ['root', 15, new Uint8Array()],
    ['root', new Date(20), Uint8Array.of(4)],
    ['empty', 10, new Uint8Array()],
    ['zero-update', 0, Uint8Array.of(8)],
    ['positive-clock', 0, Uint8Array.of(8)],
    ['positive-update', 5, Uint8Array.of(8)],
    ['positive-empty-update', 5, new Uint8Array()],
    ['positive-empty-snapshot', 0, Uint8Array.of(8)],
  ]) {
    updates.put({ docId, createdAt, bin });
  }
  tx.commit?.();
  await seeded;

  const transactions = t.mock.method(db, 'transaction');
  const docs = await reader.getAllDocsRaw();
  assert.deepEqual(
    transactions.mock.calls.map(call => call.arguments),
    [[stores, 'readonly']]
  );
  transactions.mock.restore();
  assert.deepEqual(
    docs,
    new Map([
      ['root', [1, 2, 3, 4, 5].map(byte => Uint8Array.of(byte))],
      ['child', [Uint8Array.of(6)]],
      ['positive-clock', [Uint8Array.of(7), Uint8Array.of(8)]],
      ['positive-update', [Uint8Array.of(7), Uint8Array.of(8)]],
      ['positive-empty-update', [Uint8Array.of(7)]],
      ['positive-empty-snapshot', [Uint8Array.of(8)]],
    ])
  );
  assert.equal(await reader.getDocRaw('deleted'), null);

  const cleanup = db.transaction('clocks', 'readwrite');
  const removed = new Promise((resolve, reject) => {
    cleanup.oncomplete = resolve;
    cleanup.onabort = () => reject(cleanup.error);
  });
  cleanup.objectStore('clocks').delete('deleted');
  cleanup.commit?.();
  await removed;

  const legacyDocs = new Map();
  for (const docId of Object.keys(await reader.getDocTimestamps())) {
    const raw = await reader.getDocRaw(docId);
    if (!raw) continue;
    const frames = [raw.snapshot, ...raw.updates]
      .filter(bin => bin?.byteLength > 0)
      .map(bin => new Uint8Array(bin));
    if (frames.length) legacyDocs.set(docId, frames);
  }
  assert.deepEqual(docs, legacyDocs);

  await writer.writeDocOpsNow([{ docId: 'deleted', bin: Uint8Array.of(7) }]);
  assert.deepEqual((await reader.getDocRaw('deleted')).updateTimes, [
    new Date(101),
  ]);
});

void test('writeDocOpsNow writes each update after the stored times of its document and the times the storage read or wrote', async () => {
  const idb = createMemoryIdbFactory();
  const BroadcastChannelImpl = createBroadcastBus();
  const space = { flavour: 'local', type: 'workspace', id: 'ws-now' };
  const clock = 1_000;
  const storage = createIdbWorkspaceStorage({
    ...space,
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => clock,
  });
  await storage.open();
  await storage.pushDocUpdatesBatch([
    { docId: 'doc-a', bin: Uint8Array.of(1) },
  ]);
  await storage.writeDocOpsNow([
    { docId: 'doc-a', bin: Uint8Array.of(2) },
    { docId: 'doc-a', bin: Uint8Array.of(3) },
    { docId: 'doc-b', bin: Uint8Array.of(4) },
  ]);

  const reopened = createIdbWorkspaceStorage({
    ...space,
    indexedDB: idb,
    BroadcastChannelImpl,
    now: () => clock,
  });
  await reopened.open();
  const clocks = await reopened.getDocTimestamps();
  await reopened.writeDocOpsNow([{ docId: 'doc-a', bin: Uint8Array.of(5) }]);

  for (const [docId, frames, last] of [
    ['doc-a', [[1], [2], [3], [5]], 1_003],
    ['doc-b', [[4]], 1_000],
  ]) {
    const raw = await reopened.getDocRaw(docId);
    assert.deepEqual(
      raw.updates.map(bin => [...bin]),
      frames,
      docId
    );
    assert.equal(raw.timestamp.getTime(), last, docId);
  }
  assert.deepEqual(
    Object.fromEntries(
      Object.entries(clocks).map(([id, ts]) => [id, ts.getTime()])
    ),
    { 'doc-a': 1_002, 'doc-b': 1_000 }
  );
});

void test('writeDocOpsNow writes again, after a read of the stored times, a write that another page made first in the same millisecond', async t => {
  const errors = [];
  t.mock.method(console, 'error', (...args) => errors.push(args[0]));
  const idb = createMemoryIdbFactory();
  // A second import is the storage module of another page.
  const otherPage = await import('../src/idb-storage.js?other-page');
  const open = async (create = createIdbWorkspaceStorage) => {
    const storage = create({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-race',
      indexedDB: idb,
      BroadcastChannelImpl: createBroadcastBus(),
      now: () => 1_000,
    });
    await storage.open();
    return storage;
  };
  // Two pages with a channel of their own each: neither hears of the writes
  // of the other.
  const [first, second] = [
    await open(),
    await open(otherPage.createIdbWorkspaceStorage),
  ];
  const frame = byte => ({ docId: 'doc', bin: Uint8Array.of(byte) });

  await Promise.all([
    first.writeDocOpsNow([frame(1)]),
    second.writeDocOpsNow([frame(2), frame(3)]),
  ]);
  await Promise.all([
    first.pushDocUpdate(frame(4)),
    first.writeDocOpsNow([frame(5)]),
    second.writeDocOpsNow([frame(6)]),
  ]);

  const raw = await (await open()).getDocRaw('doc');
  assert.deepEqual(raw.updates.map(bin => [...bin]).sort(), [
    [1],
    [2],
    [3],
    [4],
    [5],
    [6],
  ]);
  const times = raw.updateTimes.map(t => t.getTime());
  assert.deepEqual(
    times,
    [...new Set(times)].sort((x, y) => x - y)
  );
  assert.equal(errors.length, 1);
});

function failUpdateTransaction(tx) {
  const objectStore = tx.objectStore.bind(tx);
  const updates = objectStore('updates');
  const add = updates.add.bind(updates);
  updates.add = record => {
    add(record);
    return add(record);
  };
  tx.objectStore = name => (name === 'updates' ? updates : objectStore(name));
}

void test('closing the storage cancels a failed write and clears its retry before reopening', async t => {
  const idb = createIdbTestFactory();
  t.mock.method(console, 'error', () => {});
  const scheduled = Promise.withResolvers();
  let timer = null;
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-closed',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1_000,
    setTimeout: fn => {
      timer = fn;
      scheduled.resolve(fn);
      return 1;
    },
    clearTimeout: id => {
      assert.equal(id, 1);
      timer = null;
    },
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  let attempts = 0;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode === 'readwrite' && ++attempts <= 2) failUpdateTransaction(tx);
    return tx;
  });

  const frame = (docId, byte) => ({ docId, bin: Uint8Array.of(byte) });
  const written = storage.writeDocOpsNow([frame('old', 1)]);
  const staleRetry = await scheduled.promise;
  assert.equal(attempts, 2);
  const rejected = assert.rejects(written, /IndexedDB storage was closed/);
  storage.close();
  assert.equal(timer, null);
  await rejected;

  await storage.open();
  staleRetry();
  await storage.writeDocOpsNow([frame('new', 2)]);
  assert.equal(await storage.getDocRaw('old'), null);
  assert.deepEqual((await storage.getDocRaw('new')).updates, [
    Uint8Array.of(2),
  ]);
});

for (const phase of ['clock read', 'retry wait']) {
  void test(`failed writes retry with fresh clocks when another write arrives during the ${phase}`, async t => {
    const idb = createIdbTestFactory();
    mockBroadcastChannel(t);
    t.mock.method(Date, 'now', () => 1_000);
    const failures = [];
    t.mock.method(console, 'error', (message, error) => {
      if (message === 'IndexedDB write failed and is written again') {
        failures.push(error);
      }
    });
    const scheduled = Promise.withResolvers();
    const second = Promise.withResolvers();
    const setTimeout = globalThis.setTimeout;
    t.mock.method(globalThis, 'setTimeout', (fn, delay, ...args) => {
      if (delay !== 250) return setTimeout(fn, delay, ...args);
      scheduled.resolve(fn);
      return 1;
    });
    const opts = {
      flavour: 'local',
      type: 'workspace',
      id: `ws-overlap-${phase}`,
      indexedDB: idb,
      BroadcastChannelImpl: createBroadcastBus(),
      now: () => 1_000,
    };
    let db;
    const writer = await openDesktopStore([opts.id], {
      indexedDB: {
        open: (...args) =>
          new Proxy(idb.open(...args), {
            set(request, name, callback) {
              request[name] =
                name === 'onsuccess'
                  ? () => {
                      db = request.result;
                      callback();
                    }
                  : callback;
              return true;
            },
          }),
      },
    });
    const otherPage = await import('../src/idb-storage.js?other-page');
    const peer = otherPage.createIdbWorkspaceStorage({
      ...opts,
      BroadcastChannelImpl: createBroadcastBus(),
    });
    t.after(() => {
      db.close();
      peer.close();
    });
    const frame = (docId, byte) => ({ docId, bin: Uint8Array.of(byte) });
    await peer.pushDocUpdatesBatch([
      frame('alpha', 1),
      frame('beta', 3),
      frame('beta', 4),
    ]);

    const transaction = db.transaction.bind(db);
    const write = (docId, byte) => {
      writer.pushUpdate(opts.id, docId, Uint8Array.of(byte));
      return writer.flush();
    };
    const writeBeta = () => second.resolve(write('beta', 5));
    let reads = 0;
    let writes = 0;
    t.mock.method(db, 'transaction', (stores, mode) => {
      const tx = transaction(stores, mode);
      if (mode === 'readonly' && ++reads === 1 && phase === 'clock read') {
        queueMicrotask(writeBeta);
      }
      if (mode === 'readwrite' && ++writes === 2 && phase === 'retry wait') {
        failUpdateTransaction(tx);
      }
      return tx;
    });

    const first = write('alpha', 2);
    if (phase === 'retry wait') {
      const retry = await scheduled.promise;
      writeBeta();
      retry();
      assert.equal(reads, 1, 'the retry waits while beta is in flight');
    }
    await Promise.all([first, second.promise, writer.flush()]);
    assert.equal(reads, 2);
    assert.equal(failures.length, phase === 'clock read' ? 2 : 3);
    assert.deepEqual((await peer.getDocRaw('alpha')).updates, [
      Uint8Array.of(1),
      Uint8Array.of(2),
    ]);
    assert.deepEqual((await peer.getDocRaw('beta')).updates, [
      Uint8Array.of(3),
      Uint8Array.of(4),
      Uint8Array.of(5),
    ]);
  });
}

void test('the desktop store releases startup when a write throws before it starts', async t => {
  t.mock.method(console, 'error', () => {});
  mockBroadcastChannel(t);
  const store = await openDesktopStore(['ws-startup-error'], {
    indexedDB: createIdbTestFactory(),
  });
  store.pushUpdate('missing-workspace', 'doc', Uint8Array.of(1));
  await store.flush();
  await store.seeded;
});

void test('writeDocOpsNow writes again a failed transaction and the later deletions of its documents, in call order', async t => {
  t.mock.method(console, 'error', () => {});
  const idb = createMemoryIdbFactory();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-retry',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1_000,
  });
  await storage.open();
  idb.failNextWriteTransaction(new Error('disk full'));
  await Promise.all([
    storage.writeDocOpsNow([
      { docId: 'gone', bin: Uint8Array.of(1) },
      { docId: 'kept', bin: Uint8Array.of(2) },
    ]),
    storage.writeDocOpsNow([
      { docId: 'gone', delete: true },
      { docId: 'other', bin: Uint8Array.of(3) },
    ]),
  ]);
  for (const [docId, frames] of [
    ['gone', null],
    ['kept', [[2]]],
    ['other', [[3]]],
  ]) {
    const raw = await storage.getDocRaw(docId);
    assert.deepEqual(raw && raw.updates.map(bin => [...bin]), frames, docId);
  }
});

const update = (docId, byte) => ({ docId, bin: Uint8Array.of(byte) });
const remove = docId => ({ docId, delete: true });

async function openQuotaLimitedStorage(t, id) {
  const quota = new DOMException('Storage is full', 'QuotaExceededError');
  const warnings = t.mock.method(console, 'warn', () => {});
  const errors = t.mock.method(console, 'error', () => {});
  const failures = [];
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: `ws-quota-${id}`,
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    onDocWriteFailure: error => failures.push(error),
    setTimeout: () => assert.fail('quota failures must not start a timer'),
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  const batches = [];
  let full = true;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readwrite') return tx;
    const batch = [];
    batches.push(batch);
    const updates = tx.objectStore('updates');
    const objectStore = tx.objectStore.bind(tx);
    const add = updates.add.bind(updates);
    updates.add = record => {
      batch.push(record.docId);
      return add(record);
    };
    tx.objectStore = name => (name === 'updates' ? updates : objectStore(name));
    if (full) {
      tx.commit = () => {
        Object.defineProperty(tx, 'error', { value: quota, writable: true });
        tx.abort(quota);
      };
    }
    return tx;
  });

  return {
    storage,
    quota,
    batches,
    failures,
    warnings,
    errors,
    freeSpace: () => {
      full = false;
    },
  };
}

for (const resume of ['explicit retry', 'delete']) {
  void test(`quota failures pause without a timer, keep new writes without a transaction, and replay them on ${resume}`, async t => {
    const { storage, quota, batches, failures, warnings, errors, freeSpace } =
      await openQuotaLimitedStorage(t, resume);

    await assert.rejects(
      storage.writeDocOpsNow([update('root', 1), update('large', 2)]),
      quota
    );
    await assert.rejects(storage.retryPausedWrites(), quota);
    assert.deepEqual(failures, [quota, quota]);
    assert.equal(warnings.mock.callCount(), 1);
    assert.equal(errors.mock.callCount(), 0);
    assert.equal(await storage.getDocRaw('root'), null);
    assert.equal(await storage.getDocRaw('large'), null);

    await assert.rejects(storage.writeDocOpsNow([update('large', 4)]), quota);
    await assert.rejects(storage.writeDocOpsNow([update('large', 5)]), quota);
    freeSpace();
    await assert.rejects(storage.writeDocOpsNow([update('root', 6)]), quota);
    assert.equal(batches.length, 2);

    const replay =
      resume === 'explicit retry'
        ? storage.retryPausedWrites()
        : storage.writeDocOpsNow([remove('large'), update('root', 3)]);
    assert.deepEqual(
      batches.at(-1),
      resume === 'explicit retry'
        ? ['root', 'large', 'large', 'large', 'root']
        : ['root', 'root', 'root']
    );
    await replay;
    assert.equal(batches.length, 3);
    assert.equal(storage.retryPausedWrites(), null);
    assert.deepEqual(
      (await storage.getDocRaw('root')).updates,
      (resume === 'explicit retry' ? [1, 6] : [1, 6, 3]).map(byte =>
        Uint8Array.of(byte)
      )
    );
    assert.deepEqual(
      (await storage.getDocRaw('large'))?.updates,
      resume === 'delete' ? undefined : [2, 4, 5].map(b => Uint8Array.of(b))
    );
  });
}

for (const count of [64, 256, 512]) {
  void test(`quota failures start no transaction for ${count} new writes and an explicit retry restores them in order`, async t => {
    const { storage, quota, batches, freeSpace } =
      await openQuotaLimitedStorage(t, count);
    const frames = Array.from({ length: count }, (_, index) => {
      const bin = new Uint8Array(8 * 1024);
      new DataView(bin.buffer).setUint32(0, index);
      return bin;
    });
    for (const bin of frames) {
      await assert.rejects(
        storage.writeDocOpsNow([{ docId: 'root', bin }]),
        quota
      );
    }
    assert.equal(batches.length, 1);

    freeSpace();
    const replay = storage.retryPausedWrites();
    assert.equal(batches.at(-1).length, count);
    await replay;
    const restored = (await storage.getAllDocsRaw()).get('root');
    assert.deepEqual(restored, frames);
    t.diagnostic(
      `Started ${batches.length} transactions for ${count} writes and restored ${restored.length}/${count} frames`
    );
  });
}

const blob = (blobKey, bytes) => ({ blobKey, data: Uint8Array.from(bytes) });

for (const batching of ['same batch', 'separate batches']) {
  void test(`quota replay clears old frames and keeps a recreated document in ${batching}`, async t => {
    const quota = new DOMException('Storage is full', 'QuotaExceededError');
    t.mock.method(console, 'warn', () => {});
    const options = {
      flavour: 'local',
      type: 'workspace',
      id: 'ws-quota-recreate',
      indexedDB: createMemoryIdbFactory(),
      BroadcastChannelImpl: createBroadcastBus(),
    };
    const storage = createIdbWorkspaceStorage(options);
    t.after(() => storage.close());
    const db = await storage.open();
    await storage.writeDocOpsNow([update('page', 1)]);

    const transaction = db.transaction.bind(db);
    const writes = [];
    t.mock.method(db, 'transaction', (stores, mode) => {
      const tx = transaction(stores, mode);
      if (mode === 'readwrite') {
        writes.push({ tx, commit: tx.commit.bind(tx) });
        tx.commit = () => {};
      }
      return tx;
    });
    const failed = assert.rejects(
      storage.writeDocOpsNow([blob('image', [9]), update('page', 2)]),
      quota
    );
    const pending = storage.writeDocOpsNow([update('other', 3)]);
    writes[0].tx.abort(quota);
    await failed;

    await assert.rejects(storage.writeDocOpsNow([blob('image', [4])]), quota);
    const rebuilt = update('page', 5);
    const replay = storage.writeDocOpsNow(
      batching === 'same batch' ? [remove('page'), rebuilt] : [remove('page')]
    );
    if (batching === 'separate batches') {
      await Promise.resolve();
      await assert.rejects(storage.writeDocOpsNow([rebuilt]), quota);
    }
    assert.equal(writes.length, 2);

    writes[1].commit();
    await pending;
    assert.equal(writes.length, 3);
    writes[2].commit();
    await replay;
    storage.close();

    const reopened = createIdbWorkspaceStorage(options);
    t.after(() => reopened.close());
    assert.deepEqual(await storedBlobAndDoc(reopened, 'image', 'page'), {
      blob: [4],
      frames: [[5]],
      clock: true,
    });
    assert.deepEqual((await reopened.getDocRaw('other')).updates, [
      Uint8Array.of(3),
    ]);
  });
}

for (const [firstFailure, replacement] of [
  ['quota', 'quota'],
  ['transient', 'commit'],
  ['transient', 'quota'],
  ['transient', 'close'],
  ['transient', 'two commits'],
  ['transient', 'commit then quota'],
]) {
  void test(`blob write promises follow the replacement after a ${firstFailure} failure and ${replacement}`, async t => {
    const quota = new DOMException('Storage is full', 'QuotaExceededError');
    t.mock.method(console, 'warn', () => {});
    t.mock.method(console, 'error', () => {});
    const failed = Promise.withResolvers();
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-blob-replacement',
      indexedDB: createMemoryIdbFactory(),
      BroadcastChannelImpl: createBroadcastBus(),
      onDocWriteFailure: failed.resolve,
    });
    t.after(() => storage.close());
    const db = await storage.open();
    const transaction = db.transaction.bind(db);
    const writes = [];
    t.mock.method(db, 'transaction', (stores, mode) => {
      const tx = transaction(stores, mode);
      if (mode === 'readwrite') {
        writes.push({ tx, commit: tx.commit.bind(tx) });
        tx.commit = () => {};
      }
      return tx;
    });

    const tick = () => new Promise(resolve => setImmediate(resolve));
    const split =
      replacement.startsWith('two') || replacement.endsWith('then quota');
    let oldKeyReads = 0;
    const oldBlob = {
      get blobKey() {
        oldKeyReads += 1;
        return 'k';
      },
      data: new Uint8Array(8 * 1024 * 1024),
    };
    let oldResult = 'pending';
    const old = storage
      .writeDocOpsNow(split ? [oldBlob, blob('other', [1])] : [oldBlob])
      .then(
        () => (oldResult = 'committed'),
        error => (oldResult = error)
      );
    const newer = () =>
      storage.writeDocOpsNow([blob('k', [2])]).catch(error => error);
    let next;
    if (firstFailure === 'quota') {
      next = newer();
      writes[0].tx.abort(quota);
      await tick();
      assert.equal(oldResult, quota);
    } else {
      writes[0].tx.abort(new Error('Aborted'));
      await failed.promise;
      next = newer();
      await tick();
      assert.equal(oldResult, 'pending');
    }

    const readsAfterReplacement = oldKeyReads;
    const other = storage
      .writeDocOpsNow([blob('other', [3])])
      .catch(error => error);
    assert.equal(oldKeyReads, readsAfterReplacement);
    if (replacement === 'close') {
      storage.close();
      writes[1].tx.abort();
      writes[2].tx.abort();
      assert.match((await old).message, /storage was closed/);
      assert.equal(await next, oldResult);
      assert.equal(await other, oldResult);
      return;
    }
    if (replacement === 'quota') {
      writes[1].tx.abort(quota);
      writes[2]?.tx.abort(quota);
      assert.equal(await old, quota);
      assert.equal(await next, quota);
      assert.equal(await other, quota);
      assert.deepEqual(await storage.getAllBlobsRaw(), new Map());
      return;
    }
    writes[1].commit();
    assert.equal(await next, undefined);
    if (!split) {
      assert.equal(await old, 'committed');
    } else {
      assert.equal(oldResult, 'pending');
      if (replacement === 'commit then quota') {
        writes[2].tx.abort(quota);
        assert.equal(await old, quota);
        assert.equal(await other, quota);
        assert.deepEqual(
          await storage.getAllBlobsRaw(),
          new Map([['k', Uint8Array.of(2)]])
        );
        return;
      }
    }
    writes[2].commit();
    assert.equal(await other, undefined);
    assert.equal(await old, 'committed');
    assert.deepEqual(
      await storage.getAllBlobsRaw(),
      new Map([
        ['k', Uint8Array.of(2)],
        ['other', Uint8Array.of(3)],
      ])
    );
  });
}

void test('8192 document edits do not scan failed blob writes while quota is paused', async t => {
  const { storage, quota, batches } = await openQuotaLimitedStorage(
    t,
    'no-blob-scan'
  );
  let blobKeyReads = 0;
  await assert.rejects(
    storage.writeDocOpsNow([
      {
        get blobKey() {
          blobKeyReads += 1;
          return 'k';
        },
        data: Uint8Array.of(1),
      },
    ]),
    quota
  );
  const readsAfterFailure = blobKeyReads;
  const start = performance.now();
  for (let batch = 0; batch < 2; batch += 1) {
    for (let i = 0; i < 4096; i += 1) {
      const result = await storage
        .writeDocOpsNow([update('page', i)])
        .catch(error => error);
      assert.equal(result, quota);
    }
  }
  t.diagnostic(
    `Queued 4096 + 4096 edits in ${Math.round(performance.now() - start)} ms`
  );
  assert.equal(blobKeyReads, readsAfterFailure);
  assert.equal(batches.length, 1);
});

async function storedBlobAndDoc(storage, key, docId) {
  const [blobs, docs, times] = await Promise.all([
    storage.getAllBlobsRaw(),
    storage.getAllDocsRaw(),
    storage.getDocTimestamps(),
  ]);
  return {
    blob: blobs.get(key) && [...blobs.get(key)],
    frames: docs.get(docId)?.map(bin => [...bin]),
    clock: docId in times,
  };
}

for (const [name, error] of [
  ['an aborted', new Error('aborted')],
  [
    'a quota-blocked',
    new DOMException('Storage is full', 'QuotaExceededError'),
  ],
]) {
  void test(`${name} transaction rolls back a blob op with its document updates and clocks`, async t => {
    t.mock.method(console, 'warn', () => {});
    t.mock.method(console, 'error', () => {});
    let retry = null;
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: `ws-blob-atomic-${name}`,
      indexedDB: createIdbTestFactory(),
      BroadcastChannelImpl: createBroadcastBus(),
      setTimeout: callback => {
        retry = callback;
        return 1;
      },
      clearTimeout: () => {},
    });
    t.after(() => storage.close());
    const db = await storage.open();
    const transaction = db.transaction.bind(db);
    const scopes = [];
    let fail = true;
    t.mock.method(db, 'transaction', (stores, mode) => {
      const tx = transaction(stores, mode);
      if (mode !== 'readwrite') return tx;
      scopes.push([...stores].sort());
      if (fail) tx.commit = () => tx.abort(error);
      return tx;
    });
    const write = storage.writeDocOpsNow([
      blob('image', [1, 2, 3]),
      update('page', 4),
    ]);
    if (error.name === 'QuotaExceededError') {
      await assert.rejects(write, error);
    } else {
      while (!retry) await new Promise(resolve => setImmediate(resolve));
    }
    assert.ok(scopes.length >= 1);
    for (const scope of scopes) {
      assert.deepEqual(scope, [
        'blobData',
        'blobs',
        'clocks',
        'snapshots',
        'updates',
      ]);
    }
    assert.deepEqual(await storedBlobAndDoc(storage, 'image', 'page'), {
      blob: undefined,
      frames: undefined,
      clock: false,
    });

    fail = false;
    if (retry) {
      retry();
      await write;
    } else {
      await storage.retryPausedWrites();
    }
    assert.deepEqual(await storedBlobAndDoc(storage, 'image', 'page'), {
      blob: [1, 2, 3],
      frames: [[4]],
      clock: true,
    });
  });
}

void test('after a quota failure, new bytes of a blob replace its older failed bytes, and a retry under the same quota writes only the newest bytes', async t => {
  const quota = new DOMException('Storage is full', 'QuotaExceededError');
  t.mock.method(console, 'warn', () => {});
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-blob-quota-replace',
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    setTimeout: () => assert.fail('quota failures must not start a timer'),
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  const puts = [];
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readwrite') return tx;
    const batch = [];
    puts.push(batch);
    const objectStore = tx.objectStore.bind(tx);
    tx.objectStore = name => {
      const store = objectStore(name);
      if (name === 'blobData') {
        const put = store.put.bind(store);
        store.put = record => {
          batch.push(record.data.byteLength);
          return put(record);
        };
      }
      return store;
    };
    const commit = tx.commit.bind(tx);
    tx.commit = () => {
      if (batch.reduce((sum, size) => sum + size, 0) <= 1024 * 1024) {
        return commit();
      }
      Object.defineProperty(tx, 'error', { value: quota, writable: true });
      tx.abort(quota);
    };
    return tx;
  });

  await assert.rejects(
    storage.writeDocOpsNow([
      { blobKey: 'k', data: new Uint8Array(8 * 1024 * 1024) },
      update('page', 1),
    ]),
    quota
  );
  for (let byte = 2; byte <= 8; byte++) {
    await assert.rejects(
      storage.writeDocOpsNow([
        { blobKey: 'k', data: new Uint8Array(1024 * 1024) },
        update('page', byte),
      ]),
      quota
    );
  }
  await assert.rejects(
    storage.writeDocOpsNow([blob('k', [7]), update('page', 9)]),
    quota
  );
  await storage.retryPausedWrites();
  assert.deepEqual(puts, [[8 * 1024 * 1024], [1]]);
  assert.deepEqual(await storedBlobAndDoc(storage, 'k', 'page'), {
    blob: [7],
    frames: Array.from({ length: 9 }, (_, i) => [i + 1]),
    clock: true,
  });
});

void test('a committed blob op supersedes an older failed op of the same blob', async t => {
  t.mock.method(console, 'error', () => {});
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-blob-supersede',
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1_000,
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  t.mock.method(
    db,
    'transaction',
    (stores, mode) => {
      const tx = transaction(stores, mode);
      tx.commit = () => tx.abort(new Error('aborted'));
      return tx;
    },
    { times: 1 }
  );
  await Promise.all([
    storage.writeDocOpsNow([blob('image', [1]), update('page', 1)]),
    storage.writeDocOpsNow([blob('image', [2])]),
  ]);
  assert.deepEqual(await storedBlobAndDoc(storage, 'image', 'page'), {
    blob: [2],
    frames: [[1]],
    clock: true,
  });
});

void test('getAllBlobsRaw reads every stored blob that is not deleted in one transaction', async t => {
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-blob-read',
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
  });
  t.after(() => storage.close());
  assert.deepEqual(await storage.getAllBlobsRaw(), new Map());
  const db = await storage.open();
  await storage.writeDocOpsNow([blob('a', [1]), blob('b', [2, 3])]);
  await storage.setBlob({
    key: 'c',
    mime: 'image/png',
    data: Uint8Array.of(4),
  });
  const tx = db.transaction('blobs', 'readwrite');
  tx.objectStore('blobs').put({ key: 'c', deletedAt: new Date(1) });
  const deleted = new Promise(resolve => {
    tx.oncomplete = resolve;
  });
  tx.commit?.();
  await deleted;
  const transaction = db.transaction.bind(db);
  const reads = t.mock.method(db, 'transaction', transaction);
  const blobs = await storage.getAllBlobsRaw();
  assert.equal(reads.mock.callCount(), 1);
  assert.deepEqual(
    [...blobs].map(([key, data]) => [key, [...data]]),
    [
      ['a', [1]],
      ['b', [2, 3]],
    ]
  );
});

for (const [name, ops, frames] of [
  ['delete', [remove('note')], [[3], [4]]],
  ['delete then put', [remove('note'), update('note', 2)], [[2], [3], [4]]],
  ['put then delete', [update('note', 2), remove('note')], [[3], [4]]],
]) {
  void test(`a committed ${name} supersedes older failed ops and keeps later writes`, async t => {
    t.mock.method(console, 'error', () => {});
    const opts = {
      flavour: 'local',
      type: 'workspace',
      id: `ws-retry-${name}`,
      indexedDB: createIdbTestFactory(),
      BroadcastChannelImpl: createBroadcastBus(),
      now: () => 1_000,
    };
    const storage = createIdbWorkspaceStorage(opts);
    const peer = createIdbWorkspaceStorage(opts);
    const reader = createIdbWorkspaceStorage(opts);
    t.after(() => {
      storage.close();
      peer.close();
      reader.close();
    });
    const db = await storage.open();
    await peer.open();
    const transaction = db.transaction.bind(db);
    let attempts = 0;
    t.mock.method(db, 'transaction', (stores, mode) => {
      const tx = transaction(stores, mode);
      if (mode === 'readwrite' && [1, 3].includes(++attempts)) {
        failUpdateTransaction(tx);
      }
      return tx;
    });

    const older = storage.writeDocOpsNow([
      update('note', 1),
      remove('note'),
      update('other', 5),
    ]);
    const deleted = storage.writeDocOpsNow(ops);
    const later = storage.writeDocOpsNow([update('note', 4)]);
    await deleted;
    await peer.writeDocOpsNow([update('note', 3)]);
    await Promise.all([older, later]);

    const raw = await reader.getDocRaw('note');
    assert.deepEqual(
      raw.updates.map(bin => [...bin]),
      frames
    );
    assert.deepEqual((await reader.getDocRaw('other')).updates, [
      Uint8Array.of(5),
    ]);
  });
}

void test('a failed delete retries and preserves the updates that committed after it', async t => {
  t.mock.method(console, 'error', () => {});
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-retry-failed-delete',
    indexedDB: createIdbTestFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1_000,
  });
  t.after(() => storage.close());
  const db = await storage.open();
  await storage.writeDocOpsNow([update('note', 1)]);
  const transaction = db.transaction.bind(db);
  t.mock.method(
    db,
    'transaction',
    (stores, mode) => {
      const tx = transaction(stores, mode);
      failUpdateTransaction(tx);
      return tx;
    },
    { times: 1 }
  );
  await Promise.all([
    storage.writeDocOpsNow([update('other', 2), remove('note')]),
    storage.writeDocOpsNow([update('note', 3)]),
  ]);
  assert.deepEqual((await storage.getDocRaw('note')).updates, [
    Uint8Array.of(3),
  ]);
  assert.deepEqual((await storage.getDocRaw('other')).updates, [
    Uint8Array.of(2),
  ]);
});

void test('writeDocOpsNow applies deletions and updates in order', async () => {
  const idb = createMemoryIdbFactory();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-delete',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 1_000,
  });
  await storage.open();
  await storage.writeDocOpsNow([
    { docId: 'kept', bin: Uint8Array.of(1) },
    { docId: 'gone', bin: Uint8Array.of(2) },
    { docId: 'again', bin: Uint8Array.of(3) },
  ]);
  await storage.writeDocOpsNow([
    { docId: 'gone', delete: true },
    { docId: 'again', delete: true },
    { docId: 'again', bin: Uint8Array.of(4) },
  ]);
  for (const [docId, frames] of [
    ['kept', [[1]]],
    ['gone', null],
    ['again', [[4]]],
  ]) {
    const raw = await storage.getDocRaw(docId);
    assert.deepEqual(raw && raw.updates.map(bin => [...bin]), frames, docId);
  }
  assert.deepEqual(Object.keys(await storage.getDocTimestamps()).sort(), [
    'again',
    'kept',
  ]);
});

const ALICE = { origin: 'https://app.example.com', userId: 'alice' };
const BOB = { origin: 'https://app.example.com', userId: 'bob' };

void test('cloud spaces get one database per canonical server origin and user, and local names stay 0.27.5 names', () => {
  const name = account =>
    formatIdbName({
      flavour: 'affine-cloud',
      type: 'workspace',
      id: 'ws',
      account,
    });
  const alice = name(ALICE);
  for (const [origin, same] of [
    ['https://app.example.com', true],
    ['HTTPS://App.Example.COM', true],
    ['https://app.example.com:443/path?q=1#x', true],
    ['https://app.example.com/', true],
    ['https://app.example.com:8443', false],
    ['http://app.example.com', false],
    ['https://other.example.com', false],
  ]) {
    assert.equal(name({ origin, userId: 'alice' }) === alice, same, origin);
  }
  assert.notEqual(name(BOB), alice);
  assert.equal(canonicalizeOrigin('HTTP://LOCALHOST:80/x'), 'http://localhost');
  assert.equal(
    formatAccountScope({
      origin: 'http://10.0.0.2:3010',
      userId: 'alice@example.com',
    }),
    'http%3A%2F%2F10.0.0.2%3A3010@alice%40example.com'
  );
  assert.equal(
    alice,
    'affine-cloud@https%3A%2F%2Fapp.example.com@alice:workspace:ws'
  );
  assert.equal(
    formatIdbName({ flavour: 'local', type: 'workspace', id: 'ws' }),
    'local:workspace:ws'
  );
  assert.equal(
    formatIdbName({ flavour: 'affine-cloud', type: 'userspace', id: 'alice' }),
    'affine-cloud:userspace:alice'
  );
  for (const [opts, message] of [
    [
      { flavour: 'local', type: 'workspace', id: 'ws', account: ALICE },
      /local space/,
    ],
    [
      {
        flavour: 'cloud',
        type: 'workspace',
        id: 'ws',
        account: { origin: 'ftp://x', userId: 'a' },
      },
      /http or https/,
    ],
    [
      {
        flavour: 'cloud',
        type: 'workspace',
        id: 'ws',
        account: { origin: 'not a url', userId: 'a' },
      },
      /not a valid URL/,
    ],
    [
      {
        flavour: 'cloud',
        type: 'workspace',
        id: 'ws',
        account: { origin: 'https://user:pass@app.example.com', userId: 'a' },
      },
      /credentials/,
    ],
    [
      {
        flavour: 'cloud',
        type: 'workspace',
        id: 'ws',
        account: { origin: ALICE.origin, userId: '' },
      },
      /user ID/,
    ],
  ]) {
    assert.throws(() => formatIdbName(opts), { name: 'TypeError', message });
  }
});

void test('two accounts of one server never read or overwrite the documents of the other', async () => {
  const idb = createMemoryIdbFactory();
  const open = account =>
    createIdbWorkspaceStorage({
      flavour: 'affine-cloud',
      type: 'workspace',
      id: 'ws',
      account,
      indexedDB: idb,
      BroadcastChannelImpl: createBroadcastBus(),
      now: () => 1_000,
    });
  const alice = open(ALICE);
  const bob = open(BOB);
  await alice.open();
  await bob.open();
  await alice.writeDocOpsNow([{ docId: 'page', bin: Uint8Array.of(1) }]);
  await bob.writeDocOpsNow([{ docId: 'page', bin: Uint8Array.of(2) }]);
  assert.deepEqual((await alice.getDocRaw('page')).updates, [Uint8Array.of(1)]);
  assert.deepEqual((await bob.getDocRaw('page')).updates, [Uint8Array.of(2)]);
  assert.notEqual(alice.dbName, bob.dbName);
  assert.ok(idb.getMeta(alice.dbName) && idb.getMeta(bob.dbName));
  assert.equal(idb.getMeta('affine-cloud:workspace:ws'), undefined);
});

void test('the pushed local_seq watermark moves only across gap-free acknowledgements of the same account', async () => {
  const idb = createMemoryIdbFactory();
  const Bus = createBroadcastBus();
  const make = () =>
    createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-seq',
      indexedDB: idb,
      BroadcastChannelImpl: Bus,
    });
  const storage = make();
  const peer = make();
  await storage.open();
  await peer.open();
  const notices = [];
  peer.subscribeChanges(changes => notices.push(changes.watermarksUpdated));

  for (const [seq, pushed, advanced] of [
    [3, 0, false],
    [1, 1, true],
    [1, 1, false],
    [3, 1, false],
    [2, 3, true],
    [5, 3, false],
    [4, 5, true],
    [6, 6, true],
  ]) {
    assert.deepEqual(
      await storage.ackLocalSeq(ALICE, 'page', seq),
      { pushedLocalSeq: pushed, advanced },
      `ack ${seq}`
    );
  }
  assert.deepEqual(notices, [true, true, true, true]);
  await storage.ackLocalSeq(ALICE, 'other', 1);

  const reopened = make();
  assert.equal(await reopened.getPushedLocalSeq(ALICE, 'page'), 6);
  assert.equal(
    await reopened.getPushedLocalSeq(
      { origin: 'HTTPS://APP.example.com:443', userId: 'alice' },
      'page'
    ),
    6
  );
  assert.deepEqual(await reopened.getPushedLocalSeqs(ALICE), {
    other: 1,
    page: 6,
  });
  for (const account of [
    BOB,
    { origin: 'https://other.example.com', userId: 'alice' },
  ]) {
    assert.equal(await reopened.getPushedLocalSeq(account, 'page'), 0);
    assert.deepEqual(await reopened.getPushedLocalSeqs(account), {});
  }
  assert.deepEqual(await reopened.getPeerPushedClocks('affine-cloud'), {});
  for (const seq of [0, -1, 1.5, Number.NaN]) {
    await assert.rejects(storage.ackLocalSeq(ALICE, 'page', seq), {
      name: 'TypeError',
    });
  }
});

/**
 * Adds a key cursor to the `updatedAt` index of `snapshots` of the in-memory
 * IndexedDB double, which has none. The cursor walks the index keys in
 * order. It reads the records with the `getAll` that the double had before
 * other test wrappers, so read counters do not see it.
 */
function withSnapshotTimeCursor(factory) {
  const patched = new WeakSet();
  const patchDb = db => {
    if (patched.has(db)) return;
    patched.add(db);
    const transaction = db.transaction.bind(db);
    db.transaction = (names, mode) => {
      const tx = transaction(names, mode);
      const objectStore = tx.objectStore.bind(tx);
      tx.objectStore = storeName => {
        const store = objectStore(storeName);
        if (storeName !== 'snapshots') return store;
        const getAll = store.getAll.bind(store);
        const index = store.index.bind(store);
        store.index = indexName => {
          const found = index(indexName);
          if (indexName !== 'updatedAt') return found;
          return {
            ...found,
            openKeyCursor() {
              const req = { result: null, onsuccess: null, onerror: null };
              const all = getAll();
              all.onsuccess = () => {
                const entries = all.result
                  .map(value => ({
                    key: value.updatedAt,
                    primaryKey: value.docId,
                  }))
                  .sort(
                    (a, b) =>
                      +a.key - +b.key || (a.primaryKey < b.primaryKey ? -1 : 1)
                  );
                for (const entry of entries) {
                  req.result = { ...entry, continue() {} };
                  req.onsuccess?.();
                }
                req.result = null;
                req.onsuccess?.();
              };
              return req;
            },
          };
        };
        return store;
      };
      return tx;
    };
  };
  return {
    ...factory,
    open(name, version) {
      const req = factory.open(name, version);
      return new Proxy(req, {
        get(target, prop) {
          const value = Reflect.get(target, prop);
          if (prop === 'result' && value) patchDb(value);
          return value;
        },
      });
    },
  };
}

/**
 * Wraps an IndexedDB factory and records each request that reads stored
 * values (`get` and `getAll` of a store or index) by store name. Key cursors
 * read no values and are not recorded.
 */
function recordValueReads(factory) {
  /** @type {Array<{ store: string, method: string, key: unknown }>} */
  const reads = [];
  const wrapStore = (name, store) =>
    new Proxy(store, {
      get(target, prop) {
        if (prop === 'get' || prop === 'getAll') {
          return key => {
            reads.push({ store: name, method: prop, key });
            return target[prop](key);
          };
        }
        if (prop === 'index') {
          return indexName => {
            const index = target.index(indexName);
            return {
              getAll: key => {
                reads.push({ store: name, method: 'index.getAll', key });
                return index.getAll(key);
              },
              openKeyCursor: (...args) => index.openKeyCursor(...args),
            };
          };
        }
        return Reflect.get(target, prop);
      },
    });
  const wrapDb = db =>
    new Proxy(db, {
      get(target, prop) {
        if (prop !== 'transaction') return Reflect.get(target, prop);
        return (names, mode) => {
          const tx = target.transaction(names, mode);
          return new Proxy(tx, {
            get(txTarget, txProp) {
              if (txProp === 'objectStore') {
                return name => wrapStore(name, txTarget.objectStore(name));
              }
              return Reflect.get(txTarget, txProp);
            },
          });
        };
      },
    });
  return {
    reads,
    indexedDB: {
      ...factory,
      open(name, version) {
        const req = factory.open(name, version);
        return new Proxy(req, {
          get(target, prop) {
            const value = Reflect.get(target, prop);
            return prop === 'result' && value ? wrapDb(value) : value;
          },
        });
      },
    },
  };
}

/** Docs of a large workspace: a root, two tables, a user table, and pages. */
async function seedLargeWorkspace(idb, { pages = 1000, blobs = 50 } = {}) {
  let clock = 1_000;
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => clock++,
  });
  await storage.open();
  const ops = [
    { docId: 'ws', bin: Uint8Array.of(1) },
    { docId: 'db$docProperties', bin: Uint8Array.of(2) },
    { docId: 'db$folders', bin: Uint8Array.of(3) },
    { docId: 'userdata$alice$ws$favorite', bin: Uint8Array.of(4) },
  ];
  for (let i = 0; i < pages; i += 1) {
    ops.push({ docId: `page-${i}`, bin: Uint8Array.of(10, i & 0xff) });
    ops.push({ docId: `page-${i}`, bin: Uint8Array.of(11, i & 0xff) });
  }
  for (let i = 0; i < blobs; i += 1) {
    const data = new Uint8Array(256 * 1024);
    data[0] = i;
    ops.push({ blobKey: `blob-${i}`, data });
  }
  await storage.writeDocOpsNow(ops);
  // Snapshots of the root, a table, and two pages.
  for (const docId of ['ws', 'db$folders', 'page-7', 'page-8']) {
    const source = await storage.getDocRaw(docId);
    await storage.compactDocWithMerged({
      docId,
      mergedBin: Uint8Array.of(99, ...source.updates.at(-1)),
      source,
    });
  }
  await storage.writeDocOpsNow([{ docId: 'page-7', bin: Uint8Array.of(12) }]);
  const all = await storage.getAllDocsRaw();
  storage.close();
  return all;
}

void test('tier-1 cold reads of a 1,000-page workspace with 50 blobs read only the root, tables, and the given pages, and no blob bytes', async () => {
  const memory = withSnapshotTimeCursor(createMemoryIdbFactory());
  const all = await seedLargeWorkspace(memory);
  assert.equal(all.size, 1004);
  const { indexedDB, reads } = recordValueReads(memory);
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws',
    indexedDB,
    BroadcastChannelImpl: createBroadcastBus(),
  });
  const tier1 = await storage.getTier1DocsRaw({
    includeDocIds: ['page-7', 'page-500', 'db$folders', 'missing'],
  });
  const expected = [
    'ws',
    'db$docProperties',
    'db$folders',
    'userdata$alice$ws$favorite',
    'page-7',
    'page-500',
  ];
  assert.deepEqual([...tier1.keys()].sort(), [...expected].sort());
  for (const docId of expected) {
    assert.deepEqual(tier1.get(docId), all.get(docId), docId);
  }
  assert.deepEqual(tier1.get('page-7'), [
    Uint8Array.of(99, 11, 7),
    Uint8Array.of(12),
  ]);
  const docOf = ({ store, key }) =>
    store === 'updates' ? (key.lower ?? key)[0] : String(key);
  const valueReads = reads.filter(
    read => read.store === 'updates' || read.store === 'snapshots'
  );
  const otherPages = valueReads.filter(
    read => !expected.includes(docOf(read)) && docOf(read) !== 'missing'
  );
  assert.equal(otherPages.length, 0);
  assert.equal(reads.filter(read => read.store === 'blobData').length, 0);
  // One `getAll` reads the `clocks` records (IDs and times, no frames).
  assert.deepEqual(
    reads
      .filter(read => read.method !== 'get')
      .map(read => `${read.store}.${read.method}`),
    ['clocks.getAll']
  );
  // One read per stored update: 1 of `db$docProperties`, of the user table,
  // and of `page-7` after its snapshot, and 2 of `page-500`.
  assert.equal(valueReads.filter(read => read.store === 'updates').length, 5);
  const frameBytes = docs =>
    [...docs.values()].flat().reduce((sum, frame) => sum + frame.byteLength, 0);
  const tier1Reads = reads.length;
  reads.length = 0;
  const eagerDocs = await storage.getAllDocsRaw();
  const eagerBlobs = await storage.getAllBlobsRaw();
  const eagerRecords = reads.length;
  console.log(
    `tier-1 cold read of 1,004 documents and 50 blobs: ${valueReads.length} frame reads (${tier1Reads} value requests, ${frameBytes(tier1)} B); ` +
      `full read: ${eagerRecords} getAll requests over ${eagerDocs.size} documents (${frameBytes(eagerDocs)} B) and ${eagerBlobs.size} blobs (${frameBytes(eagerBlobs)} B)`
  );

  reads.length = 0;
  const ids = await storage.listDocIds();
  assert.deepEqual(ids.sort(), [...all.keys()].sort());
  assert.equal(reads.length, 0);

  reads.length = 0;
  const some = await storage.getDocsByIdsRaw(['page-900', 'page-8', 'missing']);
  assert.deepEqual([...some.keys()].sort(), ['page-8', 'page-900']);
  assert.deepEqual(some.get('page-900'), all.get('page-900'));
  assert.deepEqual(some.get('page-8'), all.get('page-8'));
  assert.deepEqual(
    reads
      .filter(read => read.store === 'updates')
      .map(({ method, key }) => [method, key.lower, key.upper]),
    ['page-900', 'page-8', 'missing'].map(id => ['getAll', [id], [id, []]])
  );
  assert.deepEqual([...new Set(reads.map(docOf))].sort(), [
    'missing',
    'page-8',
    'page-900',
  ]);

  reads.length = 0;
  const blob = await storage.getBlob('blob-42');
  assert.equal(blob.data[0], 42);
  assert.deepEqual(reads.map(read => `${read.store}:${read.key}`).sort(), [
    'blobData:blob-42',
    'blobs:blob-42',
  ]);
  storage.close();
});

void test('tier-1 reads of a userspace include its editor settings', async () => {
  const idb = withSnapshotTimeCursor(createMemoryIdbFactory());
  const storage = createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'userspace',
    id: 'alice',
    account: ALICE,
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 5,
  });
  await storage.open();
  await storage.writeDocOpsNow([
    { docId: 'editorSetting', bin: Uint8Array.of(1) },
    { docId: 'journal', bin: Uint8Array.of(2) },
  ]);
  assert.deepEqual(
    [...(await storage.getTier1DocsRaw()).keys()],
    ['editorSetting']
  );
});

void test('each committed write tells the other connections which documents, blobs, and watermarks changed, without frames or bytes', async () => {
  const idb = createMemoryIdbFactory();
  const Bus = createBroadcastBus();
  let clock = 100;
  const make = () =>
    createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id: 'ws-changes',
      indexedDB: idb,
      BroadcastChannelImpl: Bus,
      now: () => clock++,
    });
  const writer = make();
  const reader = make();
  await writer.open();
  await reader.open();
  const seen = [];
  reader.subscribeChanges(changes => seen.push(changes));
  const mine = [];
  writer.subscribeChanges(changes => mine.push(changes));
  const none = {
    docsUpdated: [],
    docsDeleted: [],
    blobsUpdated: [],
    blobsDeleted: [],
    watermarksUpdated: false,
  };

  const steps = [
    [
      () =>
        writer.writeDocOpsNow([
          { docId: 'a', bin: Uint8Array.of(1) },
          { docId: 'a', bin: Uint8Array.of(2) },
          { docId: 'b', delete: true },
          { blobKey: 'img', data: new Uint8Array(1024) },
        ]),
      { docsUpdated: ['a'], docsDeleted: ['b'], blobsUpdated: ['img'] },
    ],
    [
      async () => {
        const source = await writer.getDocRaw('a');
        await writer.compactDocWithMerged({
          docId: 'a',
          mergedBin: Uint8Array.of(3),
          source,
        });
      },
      { docsUpdated: ['a'] },
    ],
    [
      () => writer.pushDocUpdate({ docId: 'c', bin: Uint8Array.of(4) }),
      { docsUpdated: ['c'] },
    ],
    [
      () => writer.createDocIfMissing({ docId: 'd', bin: Uint8Array.of(5) }),
      { docsUpdated: ['d'] },
    ],
    [() => writer.deleteDoc('c'), { docsDeleted: ['c'] }],
    [
      () =>
        writer.setBlob({ key: 'x', mime: 'image/png', data: Uint8Array.of(6) }),
      { blobsUpdated: ['x'] },
    ],
    [() => writer.deleteBlob('x'), { blobsDeleted: ['x'] }],
    [() => writer.deleteBlob('img', true), { blobsDeleted: ['img'] }],
    [() => writer.ackLocalSeq(ALICE, 'a', 1), { watermarksUpdated: true }],
  ];
  for (const [run, expected] of steps) {
    seen.length = 0;
    await run();
    assert.deepEqual(seen, [{ ...none, ...expected }]);
  }
  assert.deepEqual(mine, []);
  assert.equal(await reader.getBlob('x'), null);
  assert.equal(await reader.getBlob('img'), null);
  assert.equal(
    idb.getMeta(writer.dbName).stores.get('blobData').records.size,
    1
  );
  seen.length = 0;
  await writer.ackLocalSeq(ALICE, 'a', 1);
  await writer.compactDocWithMerged({
    docId: 'a',
    mergedBin: Uint8Array.of(7),
    source: null,
  });
  assert.deepEqual(seen, []);
});

/**
 * A Web Locks API double: one exclusive lock per name, granted in request
 * order.
 */
function createFakeWebLocks() {
  const held = new Map();
  const queues = new Map();
  const grant = name => {
    if (held.has(name)) return;
    const next = queues.get(name)?.shift();
    if (!next) return;
    const holder = { done: false };
    held.set(name, holder);
    const free = () => {
      if (holder.done) return;
      holder.done = true;
      held.delete(name);
      queueMicrotask(() => grant(name));
    };
    Promise.resolve()
      .then(() => next.callback({ name, mode: 'exclusive' }))
      .then(
        value => {
          free();
          next.resolve(value);
        },
        error => {
          free();
          next.reject(error);
        }
      );
  };
  return {
    request(name, opts, callback) {
      return new Promise((resolve, reject) => {
        const entry = { callback, resolve, reject };
        const queue = queues.get(name) ?? [];
        queues.set(name, queue);
        queue.push(entry);
        opts?.signal?.addEventListener('abort', () => {
          const index = queue.indexOf(entry);
          if (index < 0) return;
          queue.splice(index, 1);
          reject(Object.assign(new Error('aborted'), { name: 'AbortError' }));
        });
        grant(name);
      });
    },
    isHeld: name => held.has(name),
    waiting: name => queues.get(name)?.length ?? 0,
  };
}

const settle = async () => {
  for (let i = 0; i < 10; i += 1) await Promise.resolve();
};

void test('exclusive Web Locks grant replication and hand it over after release', async () => {
  const locks = createFakeWebLocks();
  const dbName = 'local:workspace:ws';
  const lockName = formatReplicatorLockName(dbName);
  assert.equal(lockName, 'affine:replicator:local:workspace:ws');
  const events = [];
  const tab = id =>
    createReplicatorLease({
      dbName,
      locks,
      onLeadershipChange: active =>
        events.push([id, active, locks.isHeld(lockName)]),
    });
  const a = tab('a');
  const canceled = tab('canceled');
  const b = tab('b');
  canceled.release();
  await settle();
  assert.equal(locks.waiting(lockName), 1);
  assert.deepEqual(
    [a.canReplicateWrites(), b.canReplicateWrites()],
    [true, false]
  );
  assert.equal(a.mode, 'locks');
  a.release();
  assert.equal(a.isLeader(), false);
  await settle();
  assert.equal(b.isLeader(), true);
  b.release();
  await settle();
  assert.deepEqual(events, [
    ['a', true, true],
    ['a', false, true],
    ['b', true, true],
    ['b', false, true],
  ]);
});

void test('unavailable or rejected Web Locks leave outbound replication disabled', async () => {
  for (const locks of [
    null,
    { request: () => Promise.reject(new Error('Unavailable')) },
  ]) {
    const lease = createReplicatorLease({
      dbName: 'workspace',
      locks,
      onLeadershipChange: () => assert.fail('Unexpected replication grant'),
    });
    await settle();
    assert.equal(lease.mode, 'readonly');
    assert.equal(lease.canReplicateWrites(), false);
    assert.equal(lease.isLeader(), false);
    lease.release();
  }
});

void test('a synchronous Web Locks SecurityError leaves the lease read-only', () => {
  const lease = createReplicatorLease({
    dbName: 'workspace',
    locks: {
      request() {
        throw new DOMException('Access denied', 'SecurityError');
      },
    },
    onLeadershipChange: () => assert.fail('Unexpected replication grant'),
  });
  assert.equal(lease.mode, 'readonly');
  assert.equal(lease.canReplicateWrites(), false);
  assert.equal(lease.isLeader(), false);
  lease.release();
});

void test('frame reads return each requested document once', async () => {
  const idb = withSnapshotTimeCursor(createMemoryIdbFactory());
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-dupes',
    indexedDB: idb,
    BroadcastChannelImpl: createBroadcastBus(),
    now: () => 10,
  });
  await storage.open();
  await storage.writeDocOpsNow([
    { docId: 'ws-dupes', bin: Uint8Array.of(1) },
    { docId: 'page', bin: Uint8Array.of(2) },
    { docId: 'page', bin: Uint8Array.of(3) },
  ]);
  const frames = [Uint8Array.of(2), Uint8Array.of(3)];
  for (const docs of [
    await storage.getDocsByIdsRaw(['page', 'page', '']),
    await storage.getTier1DocsRaw({
      includeDocIds: ['ws-dupes', 'page', 'page'],
    }),
  ]) {
    assert.deepEqual(docs.get('page'), frames);
  }
  assert.deepEqual((await storage.listDocIds()).sort(), ['page', 'ws-dupes']);
});

function openDesktopReplica(idb, BroadcastChannelImpl, id) {
  return createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'workspace',
    id,
    indexedDB: idb,
    BroadcastChannelImpl,
    desktopReplica: true,
  });
}

void test('a desktop replica write reads the pending marker in its write transaction', async t => {
  const storage = openDesktopReplica(
    createMemoryIdbFactory(),
    createBroadcastBus(),
    'ws-marker-unload'
  );
  t.after(() => storage.close());
  const db = await storage.open();
  const transaction = db.transaction.bind(db);
  const reads = [];
  let commits = 0;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readwrite') return tx;
    const objectStore = tx.objectStore.bind(tx);
    tx.objectStore = name => {
      const store = objectStore(name);
      for (const read of ['get', 'getAll', 'getAllKeys', 'openCursor']) {
        const request = store[read]?.bind(store);
        if (!request) continue;
        store[read] = (...args) => {
          reads.push(`${name}.${read}`);
          return request(...args);
        };
      }
      return store;
    };
    const commit = tx.commit.bind(tx);
    tx.commit = () => {
      commits += 1;
      commit();
    };
    return tx;
  });

  const written = storage.writeDocOpsNow([
    { docId: 'page', bin: Uint8Array.of(1), pendingWrite: ['tab', 1] },
  ]);
  await written;

  assert.deepEqual(reads, ['peerClocks.get', 'clocks.get', 'peerClocks.get']);
  assert.equal(commits, 1);
  const { pending } = await storage.readDesktopReplica();
  assert.deepEqual([...pending], [['page', [['tab', 1]]]]);
});

void test('pending markers of a desktop replica merge across a reopen, a deletion, and connections', async () => {
  const idb = createMemoryIdbFactory();
  const bus = createBroadcastBus();
  const open = async () => {
    const storage = openDesktopReplica(idb, bus, 'ws-marker-merge');
    await storage.open();
    return storage;
  };
  const write = (docId, writer, version) => ({
    docId,
    bin: Uint8Array.of(version),
    pendingWrite: [writer, version],
  });
  const tabs = { first: await open(), second: await open() };

  for (const [name, tab, ops, pending, deleted] of [
    ['a first write', 'first', [write('page', 'a', 1)], [['a', 1]], undefined],
    [
      'a write of another connection keeps the marker of the first',
      'second',
      [write('page', 'b', 1)],
      [
        ['a', 1],
        ['b', 1],
      ],
      undefined,
    ],
    [
      'the first connection keeps the marker that the other posted',
      'first',
      [write('page', 'a', 2)],
      [
        ['a', 2],
        ['b', 1],
      ],
      undefined,
    ],
    [
      'a new connection merges with the stored markers',
      'reopened',
      [write('page', 'c', 1)],
      [
        ['a', 2],
        ['b', 1],
        ['c', 1],
      ],
      undefined,
    ],
    [
      'an acknowledgement removes only its writers',
      'reopened',
      [
        {
          docId: 'page',
          acknowledgedWrites: [
            ['a', 2],
            ['b', 1],
          ],
        },
      ],
      [['c', 1]],
      undefined,
    ],
    [
      'a deletion drops the write markers',
      'reopened',
      [{ docId: 'page', delete: true, pendingWrite: ['c', 2] }],
      undefined,
      [['c', 2]],
    ],
    [
      'a delete receipt removes the record',
      'reopened',
      [{ docId: 'page', acknowledgedWrites: [['c', 2]], deleteReceipt: true }],
      undefined,
      undefined,
    ],
    [
      'a stale write after the deletion cannot recreate the document',
      'second',
      [write('page', 'b', 2)],
      undefined,
      undefined,
    ],
    [
      'an explicit recreation starts a new document generation',
      'second',
      [{ ...write('page', 'b', 2), recreate: true, docEpoch: 0 }],
      [['b', 2]],
      undefined,
    ],
  ]) {
    if (!tabs[tab]) {
      tabs.first.close();
      tabs[tab] = await open();
    }
    await tabs[tab].writeDocOpsNow(ops);
    const stored = await tabs[tab].readDesktopReplica();
    assert.deepEqual(stored.pending.get('page'), pending, name);
    assert.deepEqual(stored.deleted.get('page'), deleted, name);
  }
  const db = await tabs.second.open();
  const records = await new Promise(resolve => {
    const request = db
      .transaction('peerClocks', 'readonly')
      .objectStore('peerClocks')
      .getAll();
    request.onsuccess = () => resolve(request.result);
  });
  assert.deepEqual(
    records
      .filter(({ peer }) => peer === 'web-desktop-pending')
      .map(({ peer, docId, writes, deletes, docEpoch }) => [
        peer,
        docId,
        writes,
        deletes,
        docEpoch,
      ]),
    [['web-desktop-pending', 'page', [['b', 2]], [], 1]]
  );
  tabs.second.close();
  tabs.reopened.close();
});

void test('listBlobSizes reads only the blobs metadata store and skips soft-deleted entries', async () => {
  const indexedDB = createMemoryIdbFactory();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-blob-sizes',
    indexedDB,
  });
  await storage.open();
  await storage.setBlob({
    key: 'img-a',
    mime: 'image/png',
    data: new Uint8Array([1, 2, 3, 4]),
  });
  await storage.setBlob({
    key: 'img-b',
    mime: 'image/jpeg',
    data: new Uint8Array([5, 6]),
  });
  await storage.deleteBlob('img-b', false);

  const db = await storage.open();
  const origTx = db.transaction.bind(db);
  const openedStores = [];
  db.transaction = (stores, mode) => {
    openedStores.push([].concat(stores));
    return origTx(stores, mode);
  };
  try {
    const sizes = await storage.listBlobSizes();
    assert.deepEqual(sizes, [['img-a', 4]]);
    assert.deepEqual(openedStores, [['blobs']]);
  } finally {
    db.transaction = origTx;
    storage.close();
  }
});

void test('desktop boot reads system values and keys for 1,000 cached pages', async t => {
  const storage = createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'workspace',
    account: { origin: 'https://example.com', userId: 'alex' },
    indexedDB: createMemoryIdbFactory(),
    BroadcastChannelImpl: createBroadcastBus(),
    desktopReplica: true,
    now: () => 1,
  });
  t.after(() => storage.close());
  const db = await storage.open();
  const tx = db.transaction(['snapshots', 'updates', 'clocks'], 'readwrite');
  const times = { updatedAt: new Date(50), createdAt: new Date(60) };
  const bin = new Uint8Array(16 * 1024).fill(25);
  const snapshots = tx.objectStore('snapshots');
  const updates = tx.objectStore('updates');
  const clocks = tx.objectStore('clocks');
  for (let i = 0; i < 1000; i++) {
    const docId = `page-${i}`;
    if (i % 2) snapshots.put({ docId, bin, ...times });
    else updates.put({ docId, bin, ...times });
  }
  for (const docId of [
    'workspace',
    'db$docProperties',
    'userdata$alex$favorite',
    'userdata$bela$favorite',
    'clockless-snapshot',
  ]) {
    snapshots.put({ docId, bin, ...times });
  }
  snapshots.put({ docId: 'no-valid-time', bin, updatedAt: new Date(0) });
  clocks.put({ docId: 'page-0', timestamp: new Date(2) });
  clocks.put({ docId: 'clock-only', timestamp: new Date(61) });
  const committed = new Promise(resolve => {
    tx.oncomplete = resolve;
  });
  tx.commit();
  await committed;
  await storage.writeDocOpsNow([
    { docId: 'deleted', delete: true, pendingWrite: ['tab', 1] },
    { docId: 'dirty', bin: Uint8Array.of(1), pendingWrite: ['tab', 2] },
  ]);

  const transaction = db.transaction.bind(db);
  const reads = [];
  const mock = t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readonly') return tx;
    const objectStore = tx.objectStore.bind(tx);
    tx.objectStore = name => {
      const store = objectStore(name);
      if (name !== 'snapshots' && name !== 'updates') return store;
      for (const read of ['get', 'getAll']) {
        const original = store[read].bind(store);
        store[read] = key => {
          reads.push([name, read, key]);
          return original(key);
        };
      }
      const index = store.index.bind(store);
      store.index = key => {
        const selected = index(key);
        const getAll = selected.getAll.bind(selected);
        selected.getAll = query => {
          reads.push([name, key, query]);
          return getAll(query);
        };
        return selected;
      };
      return store;
    };
    return tx;
  });
  const boot = await storage.readDesktopReplica();
  mock.mock.restore();

  const systemIds = ['db$docProperties', 'userdata$alex$favorite', 'workspace'];
  assert.deepEqual([...boot.frames.keys()].sort(), systemIds);
  assert.deepEqual(
    [...new Set(reads.map(([, , key]) => key))].sort(),
    systemIds
  );
  for (const docId of [
    'page-0',
    'page-999',
    'clock-only',
    'clockless-snapshot',
  ]) {
    assert.ok(boot.presentDocIds.has(docId), docId);
  }
  assert.ok(!boot.presentDocIds.has('deleted'));
  assert.deepEqual(boot.pending.get('dirty'), [['tab', 2]]);
  assert.deepEqual(boot.deleted.get('deleted'), [['tab', 1]]);
  const [snapshot, update, invalid, tombstone] = await storage.readDesktopDocs([
    'page-999',
    'page-0',
    'no-valid-time',
    'deleted',
  ]);
  assert.deepEqual(snapshot.frames, [bin]);
  assert.deepEqual(update.frames, [bin]);
  assert.deepEqual(invalid.frames, []);
  assert.deepEqual(tombstone, {
    frames: [],
    writes: [],
    deletes: [['tab', 1]],
    tombstone: true,
  });
  await storage.writeDocOpsNow([{ docId: 'page-0', bin: Uint8Array.of(7) }]);
  assert.equal((await storage.getDocRaw('page-0')).timestamp.getTime(), 61);
});

void test('a legacy pending delete hides stored frames and reports a tombstone to the copy reader', async t => {
  const indexedDB = createMemoryIdbFactory();
  const origin = 'https://app.affine.pro';
  const userId = 'alex';
  const id = 'legacy-copy';
  const docId = 'page-x';
  const storage = createIdbWorkspaceStorage({
    flavour: 'affine-cloud',
    type: 'workspace',
    id,
    account: { origin, userId },
    indexedDB,
    desktopReplica: true,
  });
  const db = await storage.open();
  t.after(() => storage.close());
  await storage.writeDocOpsNow([{ docId, bin: Uint8Array.of(7) }]);

  const { createDesktopCloud } = await import('../desktop/cloud.js');
  const cloud = createDesktopCloud(
    { indexedDB, crypto: globalThis.crypto, setTimeout },
    origin,
    null,
    async () => {}
  );
  const replica = await cloud.openWorkspace(origin, userId, id);
  t.after(() => replica.close());
  assert.equal((await replica.loadDocs([docId]))[0][0].length, 1);

  const tx = db.transaction('peerClocks', 'readwrite');
  const committed = new Promise((resolve, reject) => {
    tx.oncomplete = resolve;
    tx.onabort = () => reject(tx.error);
  });
  // This marker predates the tombstone flag.
  tx.objectStore('peerClocks').put({
    peer: 'web-desktop-pending',
    docId,
    deletes: [['old', 1]],
  });
  tx.commit();
  await committed;

  assert.deepEqual(await replica.loadDocs([docId]), [
    [[], [], [['old', 1]], true],
  ]);
});

void test('memory IDB clones Uint8Array and object values on write and read', async () => {
  const idb = createMemoryIdbFactory();
  const db = await new Promise((resolve, reject) => {
    const req = idb.open('clone-test', 1);
    req.onupgradeneeded = () => {
      const store = req.result.createObjectStore('docs', { keyPath: 'id' });
      store.createIndex('kind', 'kind');
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });

  const putBytes = new Uint8Array([1, 2, 3]);
  const putRecord = {
    id: 'put-doc',
    kind: 'note',
    bytes: putBytes,
    meta: { tag: 'original' },
  };
  const addBytes = new Uint8Array([4, 5, 6]);
  const addRecord = {
    id: 'add-doc',
    kind: 'note',
    bytes: addBytes,
    meta: { tag: 'added' },
  };

  const wtx = db.transaction('docs', 'readwrite');
  const writeDone = new Promise((resolve, reject) => {
    wtx.oncomplete = resolve;
    wtx.onabort = () => reject(wtx.error);
  });
  wtx.objectStore('docs').put(putRecord);
  wtx.objectStore('docs').add(addRecord);
  putBytes[0] = 99;
  putRecord.meta.tag = 'mutated-caller';
  addBytes[0] = 88;
  addRecord.meta.tag = 'mutated-add';
  wtx.commit();
  await writeDone;

  const readReq = req =>
    new Promise((resolve, reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });

  const rtx1 = db.transaction('docs', 'readonly');
  const rstore1 = rtx1.objectStore('docs');
  const [got, all, byIndex] = await Promise.all([
    readReq(rstore1.get('put-doc')),
    readReq(rstore1.getAll()),
    readReq(rstore1.index('kind').getAll('note')),
  ]);
  assert.deepEqual([...got.bytes], [1, 2, 3]);
  assert.equal(got.meta.tag, 'original');
  assert.deepEqual([...all.find(r => r.id === 'add-doc').bytes], [4, 5, 6]);
  assert.equal(all.find(r => r.id === 'add-doc').meta.tag, 'added');
  assert.deepEqual([...byIndex.find(r => r.id === 'put-doc').bytes], [1, 2, 3]);

  // Mutating returned records must not pollute the store.
  got.bytes[1] = 77;
  got.meta.tag = 'mutated-get';
  all.find(r => r.id === 'add-doc').bytes[1] = 66;
  byIndex.find(r => r.id === 'put-doc').bytes[2] = 55;

  const rtx2 = db.transaction('docs', 'readonly');
  const rstore2 = rtx2.objectStore('docs');
  const [gotAfter, addAfter] = await Promise.all([
    readReq(rstore2.get('put-doc')),
    readReq(rstore2.get('add-doc')),
  ]);
  assert.deepEqual([...gotAfter.bytes], [1, 2, 3]);
  assert.equal(gotAfter.meta.tag, 'original');
  assert.deepEqual([...addAfter.bytes], [4, 5, 6]);
  assert.equal(addAfter.meta.tag, 'added');
  db.close();
});

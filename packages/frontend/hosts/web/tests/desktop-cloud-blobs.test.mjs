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

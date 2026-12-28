import { createHash, randomUUID } from 'node:crypto';

import { PrismaClient } from '@prisma/client';
import ava from 'ava';
import Sinon from 'sinon';
import { Array as YArray, Doc, encodeStateAsUpdate, Map as YMap } from 'yjs';

import { CloudThrottlerGuard } from '../../base';
import { StorageRuntimeProvider } from '../../core/storage-runtime';
import { BlobModel } from '../../models';
import {
  collectAllBlobSizes,
  createTestingApp,
  createWorkspace,
  deleteWorkspace,
  getBlobUploadPartUrl,
  listBlobs,
  setBlob,
  TestingApp,
} from '../utils';

const test = ava.serial;

let app: TestingApp;
let tracker: Sinon.SinonStub;

test.before(async () => {
  app = await createTestingApp();
});

test.beforeEach(async () => {
  await app.initTestingDB();
  tracker = Sinon.stub(app.get(CloudThrottlerGuard), 'getTracker').resolves(
    `workspace-blobs:${randomUUID()}`
  );
});

test.afterEach.always(() => {
  tracker.restore();
});

test.after.always(async () => {
  await app.close();
});

test('should set and list blobs', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace = await createWorkspace(app);
  t.deepEqual(await listBlobs(app, workspace.id), []);

  const buffer1 = Buffer.from([0, 0]);
  const hash1 = await setBlob(app, workspace.id, buffer1);
  const buffer2 = Buffer.from([0, 1]);
  const hash2 = await setBlob(app, workspace.id, buffer2);

  t.is(hash1, sha256Base64urlWithPadding(buffer1).replace(/=+$/, ''));
  t.is(hash2, sha256Base64urlWithPadding(buffer2).replace(/=+$/, ''));

  const ret = await listBlobs(app, workspace.id);
  t.is(ret.length, 2);
  t.deepEqual(ret.map(x => x.key).sort(), [hash1, hash2].sort());
});

test('setBlob checks hexadecimal attachment keys against the uploaded content', async t => {
  await app.signupV1('u1@affine.pro');
  const workspace = await createWorkspace(app);
  const buffer = Buffer.from('immutable attachment');
  const hash = createHash('sha256').update(buffer).digest('hex');

  const keys = [
    hash,
    hash.toUpperCase(),
    Array.from(hash, (character, index) =>
      index % 2 ? character.toUpperCase() : character
    ).join(''),
  ];
  for (const key of keys) {
    t.is(await setBlob(app, workspace.id, buffer, key), key);
  }

  const docId = 'large-attachment-page';
  const [avatarKey, currentKey, historyKey] = keys;
  const root = new Doc();
  root.getMap('meta').set('avatar', avatarKey);
  const pages = new YArray();
  const rootPage = new YMap();
  rootPage.set('id', docId);
  pages.push([rootPage]);
  root.getMap('meta').set('pages', pages);
  const withPadding = (doc: Doc) => {
    doc.getMap('padding').set('bytes', new Uint8Array(18 * 1024 * 1024));
    return Buffer.from(encodeStateAsUpdate(doc));
  };
  const attachment = (key: string) => {
    const doc = new Doc();
    const blocks = doc.getMap('blocks');
    const page = new YMap();
    page.set('sys:id', 'page');
    page.set('sys:flavour', 'affine:page');
    const children = new YArray();
    children.push(['attachment']);
    page.set('sys:children', children);
    blocks.set('page', page);
    const block = new YMap();
    block.set('sys:id', 'attachment');
    block.set('sys:flavour', 'affine:attachment');
    block.set('prop:sourceId', key);
    blocks.set('attachment', block);
    return withPadding(doc);
  };
  const now = new Date();
  const db = app.get(PrismaClient);
  await db.$executeRaw`UPDATE snapshots SET blob=${withPadding(root)}
    WHERE workspace_id=${workspace.id} AND guid=${workspace.id}`;
  await db.$executeRaw`INSERT INTO snapshots(workspace_id,guid,blob,updated_at)
    VALUES(${workspace.id},${docId},${attachment(currentKey)},${now})`;
  await db.$executeRaw`INSERT INTO snapshot_histories(workspace_id,guid,blob,timestamp,expired_at)
    VALUES(${workspace.id},${docId},${attachment(historyKey)},${now},now() + interval '1 day')`;

  for (const [name, key, source] of [
    [
      'workspace avatar',
      avatarKey,
      { sourceType: 'currentDoc', docId: workspace.id },
    ],
    ['current document', currentKey, { sourceType: 'currentDoc', docId }],
    [
      'document history',
      historyKey,
      { sourceType: 'history', docId, timestampMs: now.valueOf() },
    ],
  ] as const) {
    const response = await app
      .GET(`/api/workspaces/${workspace.id}/blobs/v1/${key}`)
      .query(source)
      .ok(() => true);
    t.is(response.status, 200, `${name}: ${JSON.stringify(response.body)}`);
    t.deepEqual(response.body, buffer, name);
  }
  const unusedHash = createHash('sha256')
    .update('different attachment')
    .digest('hex');
  for (const key of [
    unusedHash,
    unusedHash.slice(1),
    `g${unusedHash.slice(1)}`,
  ]) {
    await t.throwsAsync(() => setBlob(app, workspace.id, buffer, key), {
      message: /Blob key mismatch/,
    });
  }
  t.deepEqual(
    (await listBlobs(app, workspace.id)).map(blob => blob.key).sort(),
    keys.sort()
  );
});

test('should keep partial blob metadata listing on DB path without storage scan', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace = await createWorkspace(app);
  const rt = app.get(StorageRuntimeProvider);

  const buffer1 = Buffer.from('with metadata');
  const buffer2 = Buffer.from('without metadata');
  const key1 = sha256Base64urlWithPadding(buffer1);
  const key2 = sha256Base64urlWithPadding(buffer2);
  await rt.putObject('blob', `${workspace.id}/${key1}`, buffer1, {
    contentType: 'text/plain',
    contentLength: buffer1.length,
  });
  await rt.putObject('blob', `${workspace.id}/${key2}`, buffer2, {
    contentType: 'text/plain',
    contentLength: buffer2.length,
  });

  await app.get(PrismaClient).blob.create({
    data: {
      workspaceId: workspace.id,
      key: key1,
      mime: 'text/plain',
      size: buffer1.length,
      status: 'completed',
      uploadId: null,
    },
  });

  const listed = await app.get(BlobModel).list(workspace.id);

  t.deepEqual(
    listed.map(blob => blob.key),
    [key1]
  );
});

test('should reject multipart upload part url on fs provider', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace = await createWorkspace(app);

  await t.throwsAsync(
    () =>
      getBlobUploadPartUrl(
        app,
        workspace.id,
        sha256Base64urlWithPadding(Buffer.from('blob-key')),
        'upload',
        1
      ),
    {
      message: 'Multipart upload is not supported',
    }
  );
});

test('workspace deletion remains authoritative when targeted object cleanup fails', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace = await createWorkspace(app);
  const rt = app.get(StorageRuntimeProvider);
  const key = await setBlob(app, workspace.id, Buffer.from('same-id-guard'));
  t.is(await rt.deleteWorkspaceObjects(workspace.id), 0);
  t.truthy(await rt.headObject('blob', `${workspace.id}/${key}`));
  const cleanupStub = Sinon.stub(rt, 'deleteWorkspaceObjects');
  cleanupStub.rejects(new Error('injected cleanup failure'));
  t.teardown(() => cleanupStub.restore());

  await deleteWorkspace(app, workspace.id);
  t.is(
    await app
      .get(PrismaClient)
      .workspace.findUnique({ where: { id: workspace.id } }),
    null
  );
  t.true(cleanupStub.calledOnce);
  t.is(cleanupStub.firstCall.args[0], workspace.id);
});

test('should calc all blobs size', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace1 = await createWorkspace(app);

  const buffer1 = Buffer.from([0, 0]);
  await setBlob(app, workspace1.id, buffer1);
  const buffer2 = Buffer.from([0, 1]);
  await setBlob(app, workspace1.id, buffer2);

  const workspace2 = await createWorkspace(app);

  const buffer3 = Buffer.from([0, 0]);
  await setBlob(app, workspace2.id, buffer3);
  const buffer4 = Buffer.from([0, 1]);
  await setBlob(app, workspace2.id, buffer4);

  const size = await collectAllBlobSizes(app);
  t.is(size, 8, 'failed to collect all blob sizes');
});

test('should throw error when blob size large than max file size', async t => {
  await app.signupV1('u1@affine.pro');

  const workspace = await createWorkspace(app);

  const buffer = Buffer.from(new Uint8Array(1024 * 1024 * 11));
  await t.throwsAsync(setBlob(app, workspace.id, buffer), {
    message:
      'HTTP request error, message: File truncated as it exceeds the 10485760 byte size limit.',
  });
});

function sha256Base64urlWithPadding(buffer: Buffer) {
  return createHash('sha256')
    .update(buffer)
    .digest('base64')
    .replace(/\+/g, '-')
    .replace(/\//g, '_');
}

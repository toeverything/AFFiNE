import assert from 'node:assert/strict';
import { PassThrough, Readable } from 'node:stream';

import test from 'ava';

import { BlobQuotaExceeded, StorageQuotaExceeded } from '../../error';
import { readBuffer, readBufferWithLimit } from '../stream';

test('readBuffer accepts explicitly satisfied quotas', async t => {
  const result = await readBuffer(
    Readable.from([Buffer.from('content')]),
    () => ({
      storageQuotaExceeded: false,
      blobQuotaExceeded: false,
    })
  );
  assert.equal(result.toString(), 'content');
  t.pass();
});

test('readBuffer destroys the source with the exceeded storage quota', async t => {
  const source = new PassThrough();
  const result = readBuffer(source, () => ({
    storageQuotaExceeded: true,
    blobQuotaExceeded: false,
  }));
  const rejection = assert.rejects(result, StorageQuotaExceeded);
  source.write(Buffer.from('content'));
  await rejection;
  assert.equal(source.destroyed, true);
  t.pass();
});

test('readBuffer rejects a source closed before its end', async t => {
  const source = new PassThrough();
  const result = readBufferWithLimit(source);
  const rejection = assert.rejects(result, /premature close/i);
  source.destroy();
  await rejection;
  t.pass();
});

test('readBufferWithLimit retains its inclusive byte boundary', async t => {
  assert.equal(
    (
      await readBufferWithLimit(Readable.from([Buffer.from('abc')]), 3)
    ).toString(),
    'abc'
  );
  await assert.rejects(
    readBufferWithLimit(Readable.from([Buffer.from('abcd')]), 3),
    BlobQuotaExceeded
  );
  t.pass();
});

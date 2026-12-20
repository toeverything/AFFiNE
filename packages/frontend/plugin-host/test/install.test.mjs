import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { strToU8, zipSync } from 'fflate';

import { loadModule } from './load-module.mjs';
const { installFolder } = await loadModule('../src/install.ts');

test('ZIP integrity, consent, path validation and preserving previous install', async t => {
  const tmp = await mkdtemp(join(tmpdir(), 'host-'));
  t.after(() => rm(tmp, { force: true, recursive: true }));
  const root = join(tmp, 'plugins');
  const zip = join(tmp, 'test.zip');
  const m = {
    id: 'org.example.test',
    name: 'test',
    main: 'dist/renderer.js',
    tier: 'stable',
    apiVersion: '^1',
    platforms: ['desktop'],
    version: '1.0.0',
  };
  const files = {
    'affine-plugin.json': strToU8(JSON.stringify(m)),
    'dist/renderer.js': strToU8('export {}'),
  };
  const bytes = zipSync(files);
  const hash = createHash('sha256').update(bytes).digest('hex');
  await writeFile(zip, bytes);
  const install = (digest, approve = true) =>
    installFolder(root, zip, digest, async () => approve);
  await assert.rejects(install('0'.repeat(64)), /mismatch/);
  await assert.rejects(install(hash, false), /cancelled/);
  assert.deepEqual(await readdir(root), []);
  assert.equal(await install(hash), m.id);
  const remote = 'https://plugins.example.test/package.zip';
  const fetch = t.mock.method(globalThis, 'fetch', async (url, init) => {
    assert.equal(url, remote);
    assert.equal(init.redirect, 'error');
    return new Response(bytes);
  });
  const download = hash => installFolder(root, remote, hash, async () => true);
  await assert.rejects(download(), /Provide SHA-256/);
  assert.equal(fetch.mock.callCount(), 0);
  await assert.rejects(download('0'.repeat(64)), /mismatch/);
  assert.equal(await download(hash), m.id);
  await writeFile(zip, zipSync({ ...files, '../invalid': strToU8('test') }));
  await assert.rejects(install());
  assert.deepEqual(await readdir(root), [m.id]);
  assert.equal(await readFile(join(root, m.id, m.main), 'utf8'), 'export {}');
});

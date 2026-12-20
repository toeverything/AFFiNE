import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';

import { loadModule } from './load-module.mjs';

const { stageCatalog } = await loadModule('../scripts/catalog.ts');
const id = 'org.example.bundle';
const renderer = 'dist/renderer.js';
const node = 'dist/node.js';

async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), 'affine-catalog-'));
  t.after(() => rm(root, { force: true, recursive: true }));
  const source = join(root, 'input');
  const output = join(root, 'plugins');
  const definition = {
    id,
    name: 'Bundle',
    tier: 'stable',
    apiVersion: '^1',
    version: '1.0.0',
    main: renderer,
    node,
    capabilities: ['node'],
    platforms: ['desktop', 'web'],
  };
  const files = {};
  for (const [file, text] of Object.entries({
    'affine-plugin.json': JSON.stringify(definition),
    [renderer]: 'export function activate() {}',
    [node]: 'export function run() {}',
    'dist/types.d.ts': 'export {}',
  })) {
    const target = join(source, id, file);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, text);
    files[file] = createHash('sha256').update(text).digest('hex');
  }
  const entry = { id, files, sha256: files[renderer] };
  const index = entries =>
    writeFile(join(source, 'index.json'), JSON.stringify(entries));
  await index([entry]);
  return { source, output, entry, index };
}

test('only desktop bundles contain the Node entry and its digest', async t => {
  const { source, output } = await fixture(t);
  for (const desktop of [true, false]) {
    assert.equal(await stageCatalog(source, output, desktop), 1);
    const [plugin] = JSON.parse(
      await readFile(join(output, 'index.json'), 'utf8')
    );
    assert.equal(Object.hasOwn(plugin.files, node), desktop);
    assert.equal(Object.hasOwn(plugin.files, 'dist/types.d.ts'), false);
    assert.deepEqual(
      (await readdir(join(output, id, 'dist'))).sort(),
      desktop ? ['node.js', 'renderer.js'] : ['renderer.js']
    );
  }
});

test('removing the last enabled plugin publishes an empty catalog', async t => {
  const { source, output, entry, index } = await fixture(t);
  await stageCatalog(source, output, false);
  await index([{ ...entry, enabled: false }]);
  assert.equal(await stageCatalog(source, output, false), 0);
  assert.deepEqual(await readdir(output), ['index.json']);
  assert.deepEqual(
    JSON.parse(await readFile(join(output, 'index.json'), 'utf8')),
    []
  );
});

test('invalid inputs leave the last verified catalog in place', async t => {
  const { source, output, entry, index } = await fixture(t);
  await stageCatalog(source, output, true);
  const previous = await readFile(join(output, id, renderer));
  await index([entry, entry]);
  await assert.rejects(stageCatalog(source, output, true), /Duplicate plugin/);
  await index([{ ...entry, version: '2.0.0' }]);
  await assert.rejects(stageCatalog(source, output, true), /disagree/);
  await index([entry]);
  await writeFile(join(source, id, renderer), 'changed');
  await assert.rejects(
    stageCatalog(source, output, true),
    /Integrity mismatch/
  );
  assert.deepEqual(await readFile(join(output, id, renderer)), previous);
  assert.deepEqual((await readdir(dirname(output))).sort(), [
    'input',
    'plugins',
  ]);
});

test('rejects malformed entries and overlapping catalog directories', async t => {
  const { source, output, entry, index } = await fixture(t);
  await assert.rejects(stageCatalog(source, source, false), /separate/);
  await assert.rejects(
    stageCatalog(source, dirname(source), false),
    /separate/
  );
  await assert.rejects(
    stageCatalog(source, join(source, 'out'), false),
    /separate/
  );
  for (const invalid of [
    { ...entry, id: 'Not a plugin ID' },
    { ...entry, files: { ...entry.files, '../asset': entry.sha256 } },
    { ...entry, sha256: 'invalid' },
  ]) {
    await index([invalid]);
    await assert.rejects(stageCatalog(source, output, true), {
      name: 'ZodError',
    });
  }
  await index([{ ...entry, sha256: '0'.repeat(64) }]);
  await assert.rejects(stageCatalog(source, output, true), /Conflicting/);
  delete entry.files[node];
  await index([entry]);
  await assert.rejects(
    stageCatalog(source, output, true),
    /Missing catalog entry/
  );
  assert.equal(await stageCatalog(source, output, false), 1);
});

import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createHost, dependencyId, fixture, id } from './host-fixture.mjs';
import { loadModule } from './load-module.mjs';

test('API negotiation prefers current, adapts the previous major and refuses older ranges', async () => {
  const { apiVersions, resolveAPI } = await loadModule('../src/api-version.ts');
  assert.equal(resolveAPI('^0'), undefined);
  assert.equal(resolveAPI('^1').version, '1.2.0');
  assert.equal(resolveAPI('~1.1.0').version, '1.1.0');
  assert.equal(resolveAPI('1.0.0').version, '1.0.0');
  assert.equal(resolveAPI('~1.0.0').version, '1.0.0');
  const current = { version: '3.2.0', adapt: ctx => ctx };
  const previous = {
    version: '2.5.0',
    adapt: ctx => ({ ...ctx, old: ctx.value }),
  };
  const select = apiVersions(current, previous);
  assert.equal(select('>=2'), current);
  assert.equal(select('^2').adapt({ value: 42 }).old, 42);
  assert.equal(select('^1'), undefined);
  assert.throws(
    () => apiVersions(current, { ...previous, version: '1.0.0' }),
    /previous/
  );
});

test('invalid manifests, incompatible plugins, cycles and missing versions are isolated before import', async () => {
  const runtime = createHost();
  let loaded = 0;
  const input = [
    fixture('invalid'),
    fixture(id, { dependencies: { [dependencyId]: '^1' } }),
    fixture(dependencyId, { dependencies: { [id]: '*' } }),
    fixture('a.missing', { dependencies: { 'b.c': '^2' } }),
    fixture('b.c', { apiVersion: '^2' }),
    fixture('a.desktop', { platforms: ['desktop'] }),
    fixture('a.internal', { tier: 'internals' }),
    fixture('a.bad', { main: '../renderer.js' }),
    fixture('org.good'),
  ];
  await runtime.load(
    input.map(f => ({
      ...f,
      load: async () => {
        loaded++;
        return {};
      },
    }))
  );
  assert.equal(loaded, 1);
  assert.equal(runtime.errors.length, 3);
  assert.match(runtime.entries.get(id).reason, /cycle/);
  assert.match(runtime.entries.get('a.missing').reason, /Requires/);
});

test('manifest rejects invalid, conflicting or unprivileged action placements', async () => {
  for (const editor of [
    { surfaces: ['toolbar', 'more'] },
    { surfaces: ['slash', 'slash'] },
    { surfaces: ['unknown'] },
    { surfaces: [] },
    { surfaces: ['mobile'], write: true },
  ]) {
    const runtime = createHost();
    await runtime.load([
      fixture(id, {
        contributes: { commands: [{ id: 'test', title: 'Probe', editor }] },
      }),
    ]);
    assert.equal(runtime.actions.has('test'), false);
    assert.ok(runtime.errors.length);
  }
});

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  createHost,
  dependencyId,
  fixture,
  id,
  memory,
} from './host-fixture.mjs';

test('confirmation and teardown include each enabled dependent once, leaves first', async () => {
  const saved = [];
  const runtime = createHost({ setEnabled: async key => saved.push(key) });
  const sibling = 'org.example.sibling';
  const leaf = 'org.example.leaf';
  const depends = { dependencies: { [dependencyId]: '^1' } };
  await runtime.load([
    fixture(dependencyId),
    fixture(id, depends),
    fixture(sibling, depends),
    fixture(leaf, { dependencies: { [id]: '^1', [sibling]: '^1' } }),
    { ...fixture('org.example.disabled', depends), enabled: false },
  ]);
  const affected = runtime.dependents(dependencyId).map(e => e.manifest.id);
  assert.deepEqual(affected, [leaf, id, sibling]);
  await runtime.enable(dependencyId, false);
  assert.deepEqual(saved, [...affected, dependencyId]);
  assert.deepEqual(runtime.dependents(dependencyId), []);
});

test('a failed dependency preference still publishes completed disables', async () => {
  const runtime = createHost({
    setEnabled: async key => {
      if (key === dependencyId) {
        throw new Error('Save failed');
      }
    },
  });
  await runtime.load([
    fixture(id, { dependencies: { [dependencyId]: '^1' } }),
    fixture(dependencyId),
  ]);
  const statuses = [];
  runtime.updates.subscribe(() =>
    statuses.push(runtime.entries.get(id).status)
  );
  await assert.rejects(runtime.enable(dependencyId, false), /Save failed/);
  assert.equal(statuses.at(-1), 'disabled');
  assert.equal(runtime.entries.get(dependencyId).status, 'configured');
});

test('malformed device records can be replaced without affecting other plugins', async () => {
  const storage = memory();
  const runtime = createHost({ storage });
  await runtime.load([
    fixture(id, { capabilities: ['storage'] }, { activate: ctx => ctx }),
    fixture(dependencyId),
  ]);
  await runtime.start();
  const ctx = await runtime.activate(id);
  runtime.save(dependencyId, { other: true });
  for (const raw of ['{', 'null', '[]', '42', '"text"']) {
    storage.setItem(`plugin:${id}:device`, raw);
    assert.deepEqual(ctx.storage.device.entries(), {});
    assert.deepEqual(runtime.settings(id), {});
    runtime.save(id, { enabled: false });
    ctx.storage.device.set('answer', 42);
    assert.deepEqual(runtime.settings(id), { enabled: false });
    assert.equal(ctx.storage.device.get('answer'), 42);
  }
  assert.deepEqual(runtime.settings(dependencyId), { other: true });
});

test('invalid nested settings fall back to schema defaults and preserve device data', async () => {
  const storage = memory();
  const runtime = createHost({ storage });
  const source = fixture(id, {
    contributes: { settings: { $ref: './settings.json' } },
  });
  source.schema = {
    type: 'object',
    properties: {
      limit: { type: 'integer', default: 3 },
      visible: { type: 'boolean' },
    },
  };
  await runtime.load([source]);
  const key = `plugin:${id}:device`;
  for (const settings of [42, null, [], 'invalid', false]) {
    storage.setItem(key, JSON.stringify({ settings, 'data:other': 7 }));
    assert.deepEqual(runtime.settings(id), { limit: 3 });
    runtime.save(id, { visible: false, limit: 4 });
    assert.deepEqual(runtime.settings(id), { visible: false, limit: 4 });
    assert.equal(JSON.parse(storage.getItem(key))['data:other'], 7);
  }
});

test('activation events before first render are deferred and onSlot honours the declared slot id', async () => {
  const runtime = createHost();
  const seen = [];
  await runtime.load([
    fixture(
      id,
      { activation: ['onBlock:org.example:block'] },
      { activate: () => seen.push('block') }
    ),
    fixture(
      dependencyId,
      {
        activation: ['onSlot:example.panel'],
        contributes: {
          slots: [{ slot: 'doc.sidebar', id: 'example.panel', title: 'Panel' }],
        },
      },
      { activate: () => seen.push('slot') }
    ),
  ]);
  await runtime.fire('onBlock:org.example:block');
  assert.deepEqual(seen, []);
  await runtime.start();
  assert.deepEqual(seen, ['block']);
  await runtime.fire('onSlot:doc.sidebar');
  await runtime.fire('onSlot:doc.sidebar');
  assert.deepEqual(seen, ['block', 'slot']);
});

test('commands activate their owner and observers only after startup', async () => {
  const runtime = createHost();
  runtime.account = 'alice';
  const seen = [];
  await runtime.load([
    fixture(
      id,
      { activation: ['onCommand:example.run'] },
      {
        activate: () => seen.push('observer'),
      }
    ),
    fixture(
      dependencyId,
      {
        activation: ['onCommand:example.run'],
        contributes: {
          commands: [{ id: 'example.run', title: 'Run' }],
        },
      },
      {
        activate(ctx) {
          seen.push('owner');
          ctx.commands.register('example.run', () => 42);
        },
      }
    ),
  ]);
  // Commands are registered at load time, before session reconciliation.
  await assert.rejects(runtime.execute('example.run'), /not started/);
  await assert.rejects(runtime.activate(dependencyId), /not started/);
  assert.equal(runtime.entries.get(dependencyId).status, 'configured');
  assert.equal(runtime.entries.get(dependencyId).failures, 0);
  await runtime.start();
  assert.deepEqual(seen, []);
  assert.equal(await runtime.execute('example.run'), 42);
  assert.equal(await runtime.execute('example.run'), 42);
  assert.deepEqual(seen.sort(), ['observer', 'owner']);
});

test('enabling during session reconciliation cannot reopen startup registration', async () => {
  const runtime = createHost();
  const calls = [];
  const source = fixture(
    id,
    {
      tier: 'internals',
      engines: { affine: '^0.27' },
      activation: ['onStartup'],
    },
    {
      configure() {
        calls.push('configure');
      },
      activate() {
        calls.push('activate');
      },
    }
  );
  await runtime.load([{ ...source, enabled: false }]);
  // The app has already built its framework, but start() is waiting on auth.
  await runtime.enable(id, true);
  assert.equal(runtime.entries.get(id).status, 'pending reload');
  await runtime.start();
  assert.deepEqual(calls, []);
  const reloaded = createHost();
  await reloaded.load([source]);
  await reloaded.start();
  assert.deepEqual(calls, ['configure', 'activate']);
});

test('enabling a block listener replays currently mounted blocks only', async () => {
  const runtime = createHost();
  let activations = 0;
  await runtime.load([
    {
      ...fixture(
        id,
        { activation: ['onBlock:affine:image'] },
        {
          activate() {
            activations++;
          },
        }
      ),
      enabled: false,
    },
  ]);
  await runtime.start();
  let pending;
  const unsubscribe = runtime.replayBlocks.subscribe(() => {
    pending = runtime.fire('onBlock:affine:image');
  });
  await runtime.enable(id, true);
  await pending;
  assert.equal(activations, 1);
  await runtime.enable(id, false);
  unsubscribe();
  await runtime.enable(id, true);
  assert.equal(runtime.entries.get(id).status, 'configured');
  assert.equal(activations, 1);
});

test('concurrent toggles keep a single activation and dispose it exactly once', async () => {
  const saved = [];
  const events = [];
  const runtime = createHost({
    setEnabled: async (_, enabled) => saved.push(enabled),
  });
  await runtime.load([
    {
      ...fixture(
        id,
        { activation: ['onStartup'] },
        {
          activate(ctx) {
            events.push('start');
            ctx.onDispose(() => events.push('stop'));
          },
        }
      ),
      enabled: false,
    },
  ]);
  await runtime.start();
  await assert.rejects(runtime.enable('missing.plugin', true), /Unknown/);
  await Promise.all([
    runtime.enable(id, true),
    runtime.enable(id, true),
    runtime.enable(id, false),
    runtime.enable(id, true),
  ]);
  assert.deepEqual(events, ['start', 'stop', 'start']);
  assert.deepEqual(saved, [true, false, true]);
  assert.equal(runtime.entries.get(id).status, 'active');
});

test('concurrent first commands share activation; dependencies activate first and dispose last', async () => {
  const runtime = createHost();
  const events = [];
  await runtime.load([
    fixture(
      id,
      {
        dependencies: { [dependencyId]: '^1' },
        contributes: { commands: [{ id: 'run', title: 'Run' }] },
      },
      {
        activate(ctx) {
          events.push('main');
          ctx.onDispose(() => events.push('first'));
          ctx.onDispose(() => events.push('last'));
          ctx.commands.register('run', x =>
            ctx.plugins.exports(dependencyId).double(x)
          );
        },
      }
    ),
    fixture(
      dependencyId,
      {},
      {
        activate(ctx) {
          events.push('dep');
          ctx.onDispose(() => events.push('end'));
          return { double: x => 2 * x };
        },
      }
    ),
  ]);
  await runtime.start();
  assert.deepEqual(events, []);
  assert.deepEqual(
    await Promise.all([runtime.execute('run', 4), runtime.execute('run', 7)]),
    [8, 14]
  );
  await runtime.enable(dependencyId, false);
  assert.deepEqual(events, ['dep', 'main', 'last', 'first', 'end']);
  await assert.rejects(runtime.execute('run'), /Unknown/);
});

test('timeouts revoke late registration and three failed starts require manual recovery', async () => {
  const storage = memory();
  let ctx;
  const source = fixture(
    id,
    { activation: ['onStartup'] },
    {
      activate(c) {
        ctx = c;
        return new Promise(() => {});
      },
    }
  );
  for (let i = 0; i < 3; i++) {
    const runtime = createHost({ storage, timeout: 15 });
    await runtime.load([source]);
    await runtime.start();
    assert.equal(runtime.entries.get(id).status, 'failed');
    assert.throws(() => ctx.commands.register('oops', () => {}), /disposed/);
  }
  const runtime = createHost({ storage });
  await runtime.load([fixture(id, { activation: ['onStartup'] })]);
  await runtime.start();
  assert.equal(runtime.entries.get(id).status, 'disabled');
  await runtime.enable(id, true);
  assert.equal(runtime.entries.get(id).status, 'active');
});

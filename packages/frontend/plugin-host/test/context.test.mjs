import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  createHost,
  dependencyId,
  fixture,
  id,
  memory,
} from './host-fixture.mjs';
import { loadModule, Y } from './load-module.mjs';

test('uninstall clears device data for the current plugin and account only', async () => {
  const { accountStorage } = await loadModule('../src/startup.ts', {
    localStorage: memory(),
  });
  const storage = accountStorage();
  async function signIn(account) {
    storage.setAccount(account);
    const runtime = createHost({ storage });
    const sources = [id, dependencyId].map(key =>
      fixture(
        key,
        { capabilities: ['storage'] },
        { activate: context => context }
      )
    );
    await runtime.load(sources);
    await runtime.start();
    const plugin = await runtime.activate(id);
    const other = await runtime.activate(dependencyId);
    return { runtime, plugin, other };
  }
  const first = await signIn('first');
  first.plugin.storage.device.set('note', 'original');
  const second = await signIn('second');
  assert.equal(second.plugin.storage.device.get('note'), undefined);
  second.plugin.storage.device.set('note', 'temporary');
  second.other.storage.device.set('note', 'retained');
  second.runtime.clearDeviceData(id);
  assert.deepEqual(second.plugin.storage.device.entries(), {});
  assert.equal(second.other.storage.device.get('note'), 'retained');
  const restored = await signIn('first');
  assert.equal(restored.plugin.storage.device.get('note'), 'original');
});

test('settings views refresh on workspace changes without an active document', () => {
  const runtime = createHost();
  const opened = new Y.Doc();
  const next = new Y.Doc();
  const ws = {
    id: 'notes',
    rootYDoc: opened,
    docCollection: {
      docs: new Map(),
      slots: { docListUpdated: { subscribe: () => ({ unsubscribe() {} }) } },
    },
  };
  const sessions = [];
  runtime.updates.subscribe(() =>
    sessions.push(runtime.binding.workspaceRevision)
  );
  runtime.binding.set(ws);
  runtime.binding.set(ws);
  runtime.binding.set({ ...ws, rootYDoc: next });
  runtime.binding.set();
  assert.deepEqual(sessions, [1, 2, 3]);
  opened.destroy();
  next.destroy();
});

test('remote workspace settings are scoped and old workspace subscriptions are detached', async () => {
  const runtime = createHost();
  const makeWS = id => ({
    id,
    rootYDoc: new Y.Doc(),
    docCollection: {
      docs: new Map(),
      slots: { docListUpdated: { subscribe: () => ({ unsubscribe() {} }) } },
    },
  });
  const a = makeWS('first');
  const b = makeWS('second');
  await runtime.load([
    fixture(id, { capabilities: ['workspace.write'] }, { activate: c => c }),
  ]);
  await runtime.start();
  const ctx = await runtime.activate(id);
  const seen = [];
  ctx.settings.onDidChange('color', v => seen.push(v), 'workspace');
  runtime.binding.set(a);
  runtime.save(id, { color: 'red' }, true);
  runtime.save(id, { color: 'local' });
  const peer = new Y.Doc();
  Y.applyUpdate(peer, Y.encodeStateAsUpdate(a.rootYDoc));
  peer.getMap('plugin-settings').set(id, { color: 'green' });
  Y.applyUpdate(a.rootYDoc, Y.encodeStateAsUpdate(peer));
  runtime.binding.set(b);
  a.rootYDoc.getMap('plugin-settings').set(id, { color: 'ignored' });
  runtime.save(id, { color: 'blue' }, true);
  assert.deepEqual(seen, ['red', 'green', 'blue']);
  assert.equal(ctx.settings.get('color'), 'local');
  await runtime.enable(id, false);
  assert.throws(() => ctx.commands.execute('example'), /disposed/);
});

test('capabilities, settings defaults and notification, device isolation, safe URLs', async () => {
  const runtime = createHost();
  const src = fixture(
    id,
    { contributes: { settings: { $ref: './settings.json' } } },
    { activate: c => c }
  );
  src.schema = {
    type: 'object',
    properties: { limit: { type: 'integer', default: 3 } },
  };
  await runtime.load([
    src,
    fixture(dependencyId, { capabilities: ['storage'] }, { activate: c => c }),
  ]);
  await runtime.start();
  const a = await runtime.activate(id);
  const b = await runtime.activate(dependencyId);
  assert.equal(a.node, undefined);
  assert.equal(a.editor, undefined);
  assert.throws(() => a.net.fetch('https://example.test'), /capability/);
  assert.throws(() => a.storage.device.get('x'), /capability/);
  assert.throws(() => a.plugins.exports(dependencyId), /Undeclared/);
  assert.throws(() => a.assetUrl('../dist/renderer.js'));
  b.storage.device.set('x', { val: 1 });
  assert.deepEqual(b.storage.device.get('x'), { val: 1 });
  assert.equal(a.settings.get('limit'), 3);
  let seen;
  a.settings.onDidChange('limit', n => (seen = n));
  assert.throws(() => runtime.save(id, { limit: false }));
  runtime.save(id, { limit: 8 });
  assert.equal(seen, 8);
  assert.throws(() => a.settings.set('unknown', 1), /Undeclared/);
  assert.throws(() => a.settings.set('limit', 'bad'));
  a.settings.set('limit', 12);
  assert.equal(seen, 12);
  assert.throws(() => a.settings.set('limit', 10, 'workspace'));
  const changes = [];
  const token = b.storage.device.onDidChange(keys => changes.push(keys));
  b.storage.device.set('name', 'Nora');
  b.storage.device.delete('x');
  assert.deepEqual(b.storage.device.entries(), { name: 'Nora' });
  token.dispose();
  b.storage.device.delete('name');
  assert.deepEqual(changes, [['name'], ['x']]);
});

test('stable selection snapshots, contextual commands and markers follow the plugin lifetime', async () => {
  const runtime = createHost();
  const command = {
    id: 'notes.highlight',
    title: 'Mark selection',
    editor: {
      surfaces: ['toolbar', 'mobile'],
      write: true,
      selection: 'text',
      flavours: ['affine:paragraph'],
    },
  };
  await runtime.load([
    fixture(
      id,
      {
        apiVersion: '^1.1.0',
        capabilities: ['workspace.write'],
        contributes: { commands: [command] },
      },
      { activate: c => c }
    ),
    fixture(dependencyId, {}, { activate: c => c }),
  ]);
  await runtime.start();
  const a = await runtime.activate(id);
  const b = await runtime.activate(dependencyId);
  assert.equal(a.editor, undefined);
  assert.equal(a.env.apiVersion, '1.2.0');
  assert.equal(a.env.platform, 'web');
  assert.equal(a.signal.aborted, false);
  const at = {
    workspace: 'w',
    doc: 'd',
    id: 'b',
    offset: 1,
    length: 2,
    selected: 'hi',
    writable: true,
    flavour: 'affine:paragraph',
  };
  runtime.actions.read = () => [at];
  const events = [];
  a.selection.onDidChange(target => events.push(target));
  runtime.actions.selectionChanged.emit();
  a.selection.get().id = 'bad';
  assert.deepEqual(a.selection.getAll(), [at]);
  assert.equal(at.id, 'b');
  assert.deepEqual(events, [at]);
  assert.equal(b.commands.has(command.id), true);
  a.commands.list()[0].title = 'mutated';
  assert.equal(b.commands.list()[0].title, command.title);
  assert.throws(
    () => b.commands.present(command.id, () => false),
    /Undeclared/
  );
  assert.throws(() => b.ui.registerBlockMarkers(command.id), /Undeclared/);
  const token = a.commands.present(command.id, (target, surface) =>
    surface === 'mobile' ? false : `Mark ${target.selected}`
  );
  assert.equal(runtime.actions.forTarget(at, 'toolbar')[0].title, 'Mark hi');
  for (const change of [
    { writable: false },
    { length: 0 },
    { flavour: 'affine:image' },
  ]) {
    assert.deepEqual(
      runtime.actions.forTarget({ ...at, ...change }, 'toolbar'),
      []
    );
  }
  assert.deepEqual(runtime.actions.forTarget(at, 'mobile'), []);
  token.dispose();
  assert.equal(runtime.actions.forTarget(at, 'mobile')[0].title, command.title);
  a.ui.registerBlockMarkers(command.id);
  assert.equal(runtime.actions.markers.size, 1);
  await runtime.enable(id, false);
  assert.equal(a.signal.aborted, true);
  assert.throws(() => a.selection.get(), /disposed/);
  assert.equal(b.commands.has(command.id), false);
  assert.equal(runtime.actions.markers.size, 0);
  runtime.actions.selectionChanged.emit();
  assert.equal(events.length, 1);
});

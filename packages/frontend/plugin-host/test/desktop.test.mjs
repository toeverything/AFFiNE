import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { access, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

import { installFixtures, matrixId } from './install-fixtures.mjs';
import { loadModule } from './load-module.mjs';

async function desktop(t) {
  const dir = await mkdtemp(join(tmpdir(), 'plugin-worker-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await installFixtures(dir, resolve(import.meta.dirname, '../../apps'));
  const port = new EventEmitter();
  const sent = [];
  port.start = () => {};
  port.close = () => {};
  const receive = data => port.emit('message', { data });
  port.postMessage = request => {
    sent.push(request);
    if (!request.close) {
      receive({ seq: request.seq, result: 42 });
    }
  };
  const child = new EventEmitter();
  child.postMessage = () => {};
  child.kill = t.mock.fn(() => child.emit('exit'));
  const electron = {
    app: { getPath: () => dir, getAppPath: () => dir },
    dialog: { showMessageBox: async () => ({ response: 1 }) },
    utilityProcess: { fork: t.mock.fn(() => child) },
    MessageChannelMain: class {
      port1 = port;
    },
  };
  const { pluginHandlers } = await loadModule(
    '../src/desktop.ts',
    {},
    { electron }
  );
  async function open(id, event = windowEvent(id)) {
    const installed = await pluginHandlers.list(event);
    const { grant } = installed.find(item => item.id === matrixId);
    return {
      event,
      grant,
      installed,
      call: () => pluginHandlers.call(event, grant, 'double', [21]),
      events: () => pluginHandlers.events(event, grant),
      stop: () => pluginHandlers.stop(event, grant),
    };
  }
  return {
    child,
    sent,
    receive,
    open,
    api: pluginHandlers,
    dir,
    fork: electron.utilityProcess.fork,
  };
}

function windowEvent(id) {
  const sender = new EventEmitter();
  sender.id = id;
  sender.isDestroyed = () => false;
  sender.mainFrame = { detached: false };
  return { sender, senderFrame: sender.mainFrame };
}

test('a plugin ID alone cannot authorize calls, event reads or preference changes', async t => {
  const { api, fork, open } = await desktop(t);
  const { event, installed, grant } = await open(11);
  const renderer = installed.find(item => item.id === 'org.example.shortcuts');
  assert.equal(renderer.node, false);
  await assert.rejects(api.call(event, matrixId, 'double', [21]), /grant/);
  await assert.rejects(api.events(event, matrixId), /grant/);
  await assert.rejects(api.enable(event, matrixId, true), /grant/);
  await assert.rejects(
    api.call(event, renderer.grant, 'double', [21]),
    /grant/
  );
  await assert.rejects(api.list(event), /session/);
  const other = await open(12);
  await assert.rejects(api.call(other.event, grant, 'double', [21]), /grant/);
  await assert.rejects(api.remove(other.event, grant), /grant/);
  await assert.rejects(
    api.list({ ...windowEvent(13), senderFrame: {} }),
    /session/
  );
  assert.equal(fork.mock.callCount(), 0);
});

test('preload keeps grants private and hands out only installation-bound Node ports', async t => {
  const { api } = await desktop(t);
  const event = windowEvent(11);
  const { pluginPreload } = await loadModule('../src/preload.ts');
  const claim = pluginPreload(
    Object.fromEntries(
      Object.entries(api).map(([key, handler]) => [
        key,
        (...args) => handler(event, ...args),
      ])
    )
  );
  const bridge = claim();
  assert.equal(claim(), undefined);
  assert.equal(bridge.call, undefined);
  const entries = await bridge.list();
  assert(entries.every(item => !('grant' in item)));
  assert.equal(entries.filter(item => item.node).length, 1);
  const { node } = entries.find(item => item.id === matrixId);
  assert.equal(await node.call('double', [21]), 42);
  await bridge.enable(matrixId, false);
  await assert.rejects(node.call('double', [21]), /disabled/);
  await bridge.enable(matrixId, true);
  assert.equal(await node.call('double', [21]), 42);
  await node.stop();
});

for (const operation of ['remove', 'replace']) {
  test(`${operation} blocks calls and waits for worker exit before changing files`, async t => {
    const { api, dir, open, child, fork } = await desktop(t);
    const { event, grant, call } = await open(11);
    const other = await open(12);
    const folder = join(dir, 'plugins', matrixId);
    const stopping = Promise.withResolvers();
    child.kill.mock.mockImplementation(() => {
      stopping.resolve();
      return true;
    });
    await call();
    const change =
      operation === 'remove'
        ? api.remove(event, grant)
        : api.install(event, folder);
    await Promise.race([stopping.promise, change]);
    try {
      await assert.rejects(other.call(), /changing/);
      await assert.rejects(api.enable(event, grant, true), /changing/);
      assert.equal(fork.mock.callCount(), 1);
      await access(join(folder, 'affine-plugin.json'));
    } finally {
      child.emit('exit');
      await change;
    }
    await assert.rejects(call(), /grant/);
    await assert.rejects(other.events(), /grant/);
    if (operation === 'replace') {
      const fresh = await open(13);
      assert.equal(await fresh.call(), 42);
      assert.equal(fork.mock.callCount(), 2);
      child.emit('exit');
    } else {
      await assert.rejects(access(folder), { code: 'ENOENT' });
    }
  });
}

test('a new connection waits for an idle worker to finish exiting', async t => {
  const { open, child, fork } = await desktop(t);
  const first = await open(11);
  const next = await open(12);
  await first.call();
  child.kill.mock.mockImplementation(() => true);
  await first.stop();
  const pending = next.call();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(fork.mock.callCount(), 1);
  child.emit('exit');
  assert.equal(await pending, 42);
  assert.equal(fork.mock.callCount(), 2);
  child.emit('exit');
});

test('removal revokes a reconnect waiting for the old worker to exit', async t => {
  const { api, open, child, fork } = await desktop(t);
  const first = await open(11);
  const next = await open(12);
  await first.call();
  child.kill.mock.mockImplementation(() => true);
  await first.stop();
  const reconnect = next.call();
  await new Promise(resolve => setImmediate(resolve));
  const removal = api.remove(first.event, first.grant);
  child.emit('exit');
  await Promise.all([assert.rejects(reconnect, /changing|grant/), removal]);
  assert.equal(fork.mock.callCount(), 1);
});

test('a worker that does not exit prevents deletion, even after the last client left', async t => {
  const { api, open, child, dir } = await desktop(t);
  const { event, grant, call, stop } = await open(11);
  await call();
  child.kill.mock.mockImplementation(() => true);
  await stop();
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const change = api.remove(event, grant);
  await new Promise(resolve => setImmediate(resolve));
  t.mock.timers.tick(5001);
  await assert.rejects(change, /timed out/);
  await access(join(dir, 'plugins', matrixId, 'affine-plugin.json'));
  child.emit('exit');
  await api.remove(event, grant);
});

test('removal cancels a pending spawn before the utility loads its entry', async t => {
  const { api, open, fork } = await desktop(t);
  const { event, grant, call } = await open(11);
  const pending = call();
  await Promise.all([
    assert.rejects(pending, /changing/),
    api.remove(event, grant),
  ]);
  assert.equal(fork.mock.callCount(), 0);
});

test('a reloaded window cannot receive late utility events from its old page', async t => {
  const { child, sent, open, receive } = await desktop(t);
  const first = await open(11);
  const second = await open(12);
  await first.call();
  await second.call();
  first.event.sender.emit('did-start-navigation', {
    isMainFrame: true,
    isSameDocument: false,
  });
  assert.equal(child.kill.mock.callCount(), 0);
  assert.equal(sent[2].close, true);
  assert.equal(sent[2].client, sent[0].client);
  const next = await open(11, first.event);
  await assert.rejects(first.call(), /grant/);
  await next.call();
  receive({ client: sent[0].client, name: 'answer', args: ['stale'] });
  receive({ client: sent[3].client, name: 'answer', args: ['current'] });
  assert.deepEqual(await next.events(), [
    { name: 'answer', args: ['current'] },
  ]);
  assert.deepEqual(await second.events(), []);
  await next.stop();
  second.event.sender.emit('destroyed');
  assert.equal(child.kill.mock.callCount(), 1);
});

test('a window closed during the first call leaves no idle utility process', async t => {
  const { child, open, sent } = await desktop(t);
  const { event, call } = await open(11);
  const result = call();
  event.sender.isDestroyed = () => true;
  event.sender.emit('destroyed');
  await assert.rejects(result, /client closed/);
  assert.equal(sent.length, 0);
  assert.equal(child.kill.mock.callCount(), 1);
});

test('a concurrent caller keeps the worker alive when the first frame detaches', async t => {
  const { child, open, sent } = await desktop(t);
  const first = await open(11);
  const second = await open(12);
  const abandoned = first.call();
  const active = second.call();
  first.event.senderFrame.detached = true;
  await assert.rejects(abandoned, /client closed/);
  assert.equal(await active, 42);
  assert.equal(sent.length, 1);
  assert.equal(child.kill.mock.callCount(), 0);
  second.event.sender.emit('render-process-gone');
  assert.equal(child.kill.mock.callCount(), 1);
  assert.equal(second.event.sender.listenerCount('destroyed'), 0);
});

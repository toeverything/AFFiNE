import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createHost, fixture, id } from './host-fixture.mjs';
import { loadModule, Y } from './load-module.mjs';

async function activate(runtime, capabilities = []) {
  const source = fixture(
    id,
    { capabilities },
    { activate: context => context }
  );
  await runtime.load([source]);
  await runtime.start();
  return runtime.activate(id);
}

function workspace(name, blob) {
  return {
    id: name,
    rootYDoc: new Y.Doc(),
    docCollection: {
      docs: new Map(),
      slots: { docListUpdated: { subscribe: () => ({ unsubscribe() {} }) } },
    },
    engine: { blob },
  };
}

test('stale UI calls and workspace subscriptions fail after re-enabling a plugin', async () => {
  const runtime = createHost();
  const previous = await activate(runtime);
  await runtime.enable(id, false);
  await runtime.enable(id, true);
  const current = await runtime.activate(id);

  assert.equal(current.signal.aborted, false);
  assert.equal(previous.signal.aborted, true);
  assert.throws(() => previous.workspaces.onDidOpen(assert.fail), /disposed/);
  assert.throws(() => previous.docs.onDidChangeActive(assert.fail), /disposed/);
  assert.throws(() => previous.ui.notify('stale'), /disposed/);
  assert.throws(() => previous.ui.createSandbox(), /disposed/);
  assert.throws(() => previous.ui.injectStyle('body {}'), /disposed/);
  await assert.rejects(previous.ui.confirm('stale'), /disposed/);
});

test('workspace switches discard pending blob and search results, even for the same workspace ID', async () => {
  const search = Promise.withResolvers();
  const blob = Promise.withResolvers();
  const runtime = createHost({ search: () => search.promise });
  const context = await activate(runtime, ['storage']);
  const original = workspace('notes', { get: () => blob.promise });
  runtime.binding.set(original);

  const results = context.search.query(original, 'private');
  const attachment = context.storage.blobs.get('attachment');
  runtime.binding.set(workspace('notes'));
  search.resolve([{ docId: 'original' }]);
  blob.resolve({ data: new Uint8Array([42]), mime: 'text/plain' });
  await Promise.all([
    assert.rejects(results, /Closed workspace/),
    assert.rejects(attachment, /Closed workspace/),
  ]);
});

test('pending blob writes reject after a workspace switch or disposal', async () => {
  for (const dispose of [false, true]) {
    const started = Promise.withResolvers();
    const finish = Promise.withResolvers();
    const runtime = createHost();
    const context = await activate(runtime, ['storage', 'workspace.write']);
    runtime.binding.set(
      workspace('notes', {
        set() {
          started.resolve();
          return finish.promise;
        },
      })
    );
    const result = context.storage.blobs.put(new Blob(['hello']));
    await started.promise;
    if (dispose) {
      await runtime.enable(id, false);
    } else {
      runtime.binding.set(workspace('notes'));
    }
    finish.resolve();
    await assert.rejects(result, dispose ? /disposed/ : /Closed workspace/);
  }
});

test('network requests respect both the caller signal and plugin disposal', async t => {
  t.mock.method(globalThis, 'fetch', (_url, { signal }) => {
    return new Promise((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), {
        once: true,
      });
    });
  });
  const runtime = createHost();
  const context = await activate(runtime, ['net']);
  const caller = new AbortController();
  const url = 'https://example.test/fixture';
  const first = context.net.fetch(url, { signal: caller.signal });
  const second = context.net.fetch(url);
  caller.abort();
  await assert.rejects(first, { name: 'AbortError' });
  assert.equal(context.signal.aborted, false);
  await runtime.enable(id, false);
  await assert.rejects(second, { name: 'AbortError' });
});

test('disposal removes listeners still waiting for the current event', async () => {
  const runtime = createHost();
  const context = await activate(runtime);
  const events = [];
  context.workspaces.onDidOpen(() => {
    events.push('first');
    second.dispose();
    context.workspaces.onDidOpen(() => events.push('late'));
  });
  const second = context.workspaces.onDidOpen(() => events.push('second'));
  runtime.binding.set(workspace('first'));
  assert.deepEqual(events, ['first']);
  runtime.binding.set(workspace('second'));
  assert.deepEqual(events, ['first', 'first', 'late']);
});

test('a late utility process event cannot reach a replacement subscription', async () => {
  const timers = new Set();
  const { nodeBridge } = await loadModule('../src/desktop-bridge.ts', {
    setTimeout(callback) {
      timers.add(callback);
      return callback;
    },
    clearTimeout(callback) {
      timers.delete(callback);
    },
  });
  const first = Promise.withResolvers();
  const received = [];
  let calls = 0;
  const bridge = nodeBridge({
    stop: async () => {},
    events: async () => {
      calls++;
      return calls === 1 ? first.promise : [{ name: 'answer', args: [42] }];
    },
  });
  function tick() {
    assert.equal(timers.size, 1);
    const [callback] = timers;
    timers.delete(callback);
    callback();
  }

  const unsubscribe = bridge.onEvent('answer', value => received.push(value));
  tick();
  assert.equal(timers.size, 0);
  await bridge.stop();
  const replacement = bridge.onEvent('answer', value => received.push(value));
  unsubscribe();
  first.resolve([{ name: 'answer', args: [1] }]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(received, []);
  tick();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(received, [42]);
  replacement();
  assert.equal(timers.size, 0);
});

import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { test } from 'node:test';

import { IDBFactory } from 'fake-indexeddb';

import { loadModule } from './load-module.mjs';

const { discover } = await loadModule('../src/catalog.ts');
const id = 'org.example.integrity';
const renderer = 'dist/renderer.js';
const meta = 'affine-plugin.json';
const css = 'dist/style.css';
const digest = data => createHash('sha256').update(data).digest('hex');
const plugin = JSON.stringify({
  id,
  apiVersion: '^1',
  name: 'test',
  version: '1.0.0',
  tier: 'stable',
  platforms: ['web'],
  main: renderer,
});

test('a withdrawn Android catalog stays empty on the next offline boot', async () => {
  let status = 200;
  const { discover } = await loadModule('../src/catalog.ts', {
    indexedDB: new IDBFactory(),
    fetch: async url => {
      if (!status) {
        throw new Error('Offline');
      }
      if (url.endsWith('index.json')) {
        return status === 200
          ? Response.json([id])
          : new Response(null, { status });
      }
      return url.endsWith(meta)
        ? new Response(plugin)
        : new Response(null, { status: 404 });
    },
  });
  const load = async code => {
    status = code;
    const errors = [];
    const sources = await discover(
      'android',
      'https://example.test/',
      errors,
      true
    );
    assert.deepEqual(errors, []);
    return sources.map(source => source.manifest.id);
  };
  for (const removed of [404, 410]) {
    assert.deepEqual(await load(200), [id]);
    await assert.rejects(load(503), /HTTP 503/);
    assert.deepEqual(await load(0), [id]);
    assert.deepEqual(await load(removed), []);
    assert.deepEqual(await load(0), []);
  }
});

test('web preferences are read only after the session identifies the account', async () => {
  const reads = [];
  let session;
  const { accountStorage, discoverSources } = await loadModule(
    '../src/startup.ts',
    {
      location: { href: 'https://example.test/' },
      localStorage: {
        getItem(key) {
          reads.push(key);
          return key === `extensions:alice:enabled:${id}` ? 'false' : null;
        },
      },
      fetch: async url => {
        if (url === '/api/auth/session') {
          return session();
        }
        if (url.endsWith('index.json')) {
          return Response.json([id]);
        }
        return url.endsWith(meta)
          ? new Response(plugin)
          : new Response(null, { status: 404 });
      },
    }
  );
  for (session of [
    () => Promise.reject(new DOMException('Timed out', 'TimeoutError')),
    () => Response.json({}, { status: 503 }),
    () => new Response('invalid'),
    () => Response.json({ user: {} }),
  ]) {
    const errors = [];
    const { sources } = await discoverSources('web', accountStorage(), errors);
    assert.deepEqual(sources, []);
    assert.match(errors[0], /session unavailable/);
    assert.deepEqual(reads, []);
  }
  session = () => Response.json({ user: { id: 'alice' } });
  const signedIn = await discoverSources('web', accountStorage(), []);
  assert.equal(signedIn.sources[0].enabled, false);
  assert.deepEqual(reads, [`extensions:alice:enabled:${id}`]);
  for (const anonymous of [{ user: null }, {}]) {
    session = () => Response.json(anonymous);
    const result = await discoverSources('mobile', accountStorage(), []);
    assert.equal(result.account, 'local');
    assert.equal(result.sources[0].enabled, true);
  }
});

test('a session change during discovery selects the new account before loading', async () => {
  let account = 'alice';
  const { accountStorage, discoverSources } = await loadModule(
    '../src/startup.ts',
    {
      location: { href: 'https://example.test/' },
      localStorage: {
        getItem: key =>
          key === `extensions:bob:enabled:${id}` ? 'false' : null,
      },
      fetch: async url => {
        if (url === '/api/auth/session') {
          return Response.json({ user: { id: account } });
        }
        if (url.endsWith('index.json')) {
          return Response.json([id]);
        }
        account = 'bob';
        return url.endsWith(meta)
          ? new Response(plugin)
          : new Response(null, { status: 404 });
      },
    }
  );
  const result = await discoverSources('web', accountStorage(), []);
  assert.equal(result.account, 'bob');
  assert.equal(result.sources[0].enabled, false);
});

test('an SDK catalog verifies the manifest, renderer, styles and worker before use', async t => {
  const body = {
    [meta]: plugin,
    [renderer]: 'export {}',
    [css]: 'body{}',
    'dist/worker.js': 'self.close()',
  };
  const files = Object.fromEntries(
    Object.entries(body).map(([name, value]) => [name, digest(value)])
  );
  const entry = { id, files };
  const root = 'https://example.test/plugins/';
  const load = () => discover('web', root, errors);
  const errors = [];
  let corrupt;
  t.mock.method(globalThis, 'fetch', async (url, init) => {
    assert.equal(init.credentials, 'omit');
    if (url === root + 'index.json') {
      return Response.json([entry]);
    }
    const path = url.slice((root + id + '/').length);
    return new Response(path === corrupt ? 'changed' : body[path]);
  });
  for (corrupt of [meta, css]) {
    assert.deepEqual(await load(), []);
    assert.match(errors.pop(), /integrity/);
  }
  for (corrupt of [renderer, 'dist/worker.js']) {
    const [source] = await load();
    await assert.rejects(source.load(), /integrity/);
  }
  entry.sha256 = digest('other');
  assert.deepEqual(await load(), []);
  assert.match(errors.pop(), /conflicting/);
});

test('runtime discovery checks catalog versions against the manifest like staging', async t => {
  const root = 'https://example.test/plugins/';
  const errors = [];
  let version = '2.0.0';
  t.mock.method(globalThis, 'fetch', async url => {
    if (url === root + 'index.json') {
      return Response.json([{ id, version }]);
    }
    return url.endsWith(meta)
      ? new Response(plugin)
      : new Response(null, { status: 404 });
  });
  assert.deepEqual(await discover('web', root, errors), []);
  assert.match(errors.pop(), /disagree/);
  version = '1.0.0';
  const [source] = await discover('mobile', root, errors);
  assert.equal(source.manifest.version, version);
  assert.equal(source.bundled, false);
  assert.deepEqual(errors, []);
});

test('one malformed catalog entry cannot prevent discovery of another plugin', async t => {
  const root = 'https://example.test/plugins/';
  const errors = [];
  const requests = [];
  t.mock.method(globalThis, 'fetch', async url => {
    requests.push(url);
    if (url === root + 'index.json') {
      return Response.json({
        plugins: [
          { id: 'org.example.bad', sha256: '' },
          { id: 'org.example.hidden', enabled: false },
          id,
        ],
      });
    }
    if (url === `${root}${id}/${meta}`) {
      return new Response(plugin);
    }
    return new Response(null, { status: 404 });
  });
  const sources = await discover('web', root, errors);
  assert.equal(errors.length, 1);
  assert.match(errors[0], /Invalid SHA-256 for org.example.bad/);
  assert.deepEqual(requests, [
    root + 'index.json',
    `${root}${id}/${meta}`,
    `${root}${id}/${css}`,
  ]);
  assert.equal(sources.length, 1);
  assert.equal(sources[0].manifest.id, id);
});

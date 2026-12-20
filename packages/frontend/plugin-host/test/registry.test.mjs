import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';

import { build } from 'esbuild';

import { createHost, dependencyId, fixture, id } from './host-fixture.mjs';

const require = createRequire(import.meta.url);

test('BlockSuite DI commits complete setups, rejects late schemas and ignores disposed hooks', async () => {
  const { outputFiles } = await build({
    stdin: {
      resolveDir: import.meta.dirname,
      contents: `export {Container,createIdentifier} from '@blocksuite/global/di';`,
    },
    format: 'cjs',
    platform: 'node',
    bundle: true,
    write: false,
  });
  const module = { exports: {} };
  new Function('module', 'require', outputFiles[0].text)(module, require);
  const { Container, createIdentifier } = module.exports;
  const schema = createIdentifier('BlockSchema');
  const key = createIdentifier('probe');
  const runtime = createHost({
    modules: { '@blocksuite/affine/store': { BlockSchemaIdentifier: schema } },
  });
  const tier = {
    tier: 'internals',
    engines: { affine: '~0.27.5' },
    activation: ['onStartup'],
  };
  let token;
  await runtime.load([
    fixture(id, tier, {
      activate({ editor }) {
        editor.registerView(['page'], () => ({
          setup(di) {
            di.addValue(key, 0);
          },
        }));
        editor.registerView(['page'], () => ({
          setup() {
            throw new Error('view failed');
          },
        }));
      },
    }),
    fixture('org.example.schema', tier, {
      activate({ editor }) {
        editor.registerStore(() => ({
          setup(di) {
            di.addValue(schema('bad:flavour'), {});
          },
        }));
      },
    }),
    fixture('org.example.async', tier, {
      activate({ editor }) {
        editor.registerView(['page'], () => ({
          async setup(di) {
            await Promise.resolve();
            di.addValue(key, 9);
          },
        }));
      },
    }),
    fixture(dependencyId, tier, {
      activate({ editor }) {
        token = editor.registerView(['page'], () => ({
          setup(di) {
            di.addValue(key, 42);
            queueMicrotask(() => di.addValue(key, 7, { override: true }));
          },
        }));
      },
    }),
  ]);
  await runtime.start();
  const store = new Container();
  runtime.extensions.applyExtensions(store, 'stores', 'store');
  assert.match(
    runtime.entries.get('org.example.schema').reason,
    /registerSchema/
  );
  assert.equal(store.getFactoryAll(schema).size, 0);
  const view = new Container();
  runtime.extensions.applyExtensions(view, 'views', 'page');
  await Promise.resolve();
  assert.match(runtime.entries.get(id).reason, /view failed/);
  assert.match(runtime.entries.get('org.example.async').reason, /synchronous/);
  assert.equal(view.provider().get(key), 42);
  token.dispose();
  const later = new Container();
  runtime.extensions.applyExtensions(later, 'views', 'page');
  assert.equal(later.size, 0);
});

test('Framework setup rolls back a whole plugin and isolates delayed changes', async () => {
  const runtime = createHost();
  class Graph {
    map = new Map();

    clone() {
      const graph = new Graph();
      graph.map = new Map(this.map);
      return graph;
    }
  }
  const graph = new Graph();
  graph.map.set('service', 42);
  const tier = { tier: 'internals', engines: { affine: '~0.27.5' } };
  await runtime.load([
    fixture(id, tier, {
      configure(host) {
        host.framework.configure(draft => draft.map.set('service', 0));
        host.framework.configure(() => {
          throw new Error('broken');
        });
      },
    }),
    fixture(dependencyId, tier, {
      configure(host) {
        host.framework.configure(draft => {
          draft.map.set('ok', 7);
          queueMicrotask(() => draft.map.clear());
        });
      },
    }),
  ]);
  runtime.extensions.applyFramework(graph);
  await Promise.resolve();
  assert.equal(runtime.entries.get(id).status, 'failed');
  assert.equal(runtime.entries.get(dependencyId).status, 'configured');
  assert.deepEqual(
    [...graph.map],
    [
      ['service', 42],
      ['ok', 7],
    ]
  );
});

test('invalid plugin schemas are isolated before the app evaluates its global schema', async () => {
  const runtime = createHost({
    modules: {
      '@blocksuite/affine/store': {
        BlockSchema: { parse: s => s },
        Text: class Text {},
        internalPrimitives: {},
        BlockSchemaExtension: () => ({}),
      },
    },
  });
  const tier = { tier: 'internals', engines: { affine: '~0.27.5' } };
  const block = id => ({
    ...tier,
    contributes: { blockFlavours: [id + ':card'] },
  });
  await runtime.load([
    fixture(id, block(id), {
      configure(api) {
        api.editor.registerSchema({
          model: { flavour: id + ':card', props: () => ({}) },
        });
      },
    }),
    fixture(dependencyId, block(dependencyId), { configure() {} }),
    fixture('org.example.ok'),
  ]);
  assert.match(runtime.entries.get(id).reason, /text fallback/);
  assert.match(runtime.entries.get(dependencyId).reason, /Missing schema/);
  assert.equal(runtime.extensions.schemas.size, 0);
  assert.equal(runtime.entries.get('org.example.ok').status, 'configured');
});

test('configure registration ends before a queued microtask can use it', async () => {
  const runtime = createHost();
  let denied = false;
  await runtime.load([
    fixture(
      id,
      { tier: 'internals', engines: { affine: '~0.27.5' } },
      {
        configure(api) {
          queueMicrotask(() => {
            try {
              api.framework.configure(() => {});
            } catch {
              denied = true;
            }
          });
        },
      }
    ),
  ]);
  assert(denied);
  assert.equal(runtime.extensions.framework.size, 0);
});

test('late configure and async configure are rejected and failures revoke dependents', async () => {
  const runtime = createHost();
  let retained;
  const tier = { tier: 'internals', engines: { affine: '~0.27.5' } };
  await runtime.load([
    fixture(id, tier, {
      configure(host) {
        retained = host;
        host.framework.configure(() => {});
      },
    }),
    fixture(
      dependencyId,
      { ...tier, dependencies: { [id]: '*' } },
      { activate: ctx => ctx }
    ),
    fixture('bad.async', tier, {
      async configure(host) {
        host.editor.registerView(['page'], () => []);
        await Promise.resolve();
      },
    }),
  ]);
  assert.equal(runtime.entries.get('bad.async').status, 'failed');
  assert.equal(runtime.extensions.views.size, 0);
  assert.throws(() => retained.framework.configure(() => {}), /Only allowed/);
  await runtime.start();
  await runtime.activate(dependencyId);
  runtime.fail(runtime.entries.get(id), 'setup failed');
  assert.equal(runtime.entries.get(dependencyId).status, 'failed');
  assert.equal(runtime.extensions.framework.size, 0);
  assert.throws(() => retained.editor.registerView([], () => []), /disposed/);
});

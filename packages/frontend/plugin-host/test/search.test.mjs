import assert from 'node:assert/strict';
import { EventEmitter, once } from 'node:events';
import { test } from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { BroadcastChannel } from 'node:worker_threads';

import { loadModule } from './load-module.mjs';

const provider = (fn, id = 'org.example.search') => ({
  fn,
  owner: { manifest: { id } },
});

async function setup(t, Channel = BroadcastChannel) {
  const { listen, createPluginIndex } = await loadModule('../src/search.ts', {
    BroadcastChannel: Channel,
    indexedDB: {},
  });
  const jobs = new EventEmitter();
  const index = createPluginIndex('workspace', id =>
    jobs.emit('scheduled', id)
  );
  t.after(() => index.close());
  const renderer = (providers, workspace = 'workspace') => {
    const stop = listen(() => workspace, providers);
    t.after(stop);
    return stop;
  };
  const scheduled = () =>
    once(jobs, 'scheduled', { signal: AbortSignal.timeout(6000) });
  async function page(id, timestamp = 1) {
    const content = [];
    const { complete, enriched } = await index.enrich(
      id,
      [
        {
          get: key => (key === 'blockId' ? ['a'] : ['photo']),
          insert: (field, text) => content.push([field, text]),
        },
      ],
      timestamp
    );
    assert.equal(enriched, content.length > 0);
    return { complete, content };
  }
  return { index, renderer, scheduled, page };
}

test('a cached page withdraws its providers until restored and detaches on cleanup', async () => {
  const page = new EventTarget();
  const revisions = [];
  class Channel {
    postMessage({ revision }) {
      revisions.push(revision);
    }

    close() {}
  }
  const { listen } = await loadModule('../src/search.ts', {
    globalThis: page,
    BroadcastChannel: Channel,
  });
  const stop = listen(
    () => 'workspace',
    () => [provider(() => 'text')]
  );
  const restore = () =>
    page.dispatchEvent(
      Object.assign(new Event('pageshow'), { persisted: true })
    );
  page.dispatchEvent(new Event('pagehide'));
  stop.announce();
  assert.deepEqual(revisions, [1, null]);
  restore();
  stop();
  restore();
  assert.deepEqual(revisions, [1, null, 2, null]);
});

test('provider changes invalidate unchanged documents, including on removal', async t => {
  const { index, renderer, scheduled, page } = await setup(t);
  assert.equal(index.isCurrent('old'), true);
  const providers = [];
  const stop = renderer(() => providers);
  renderer(() => [provider(() => 'unrelated')], 'other');
  providers.push(
    provider(({ docId, blockId, blobId }) => [docId, blockId, blobId].join(':'))
  );
  stop.announce();
  await scheduled();
  assert.equal(index.isCurrent('old'), false);
  const ids = ['old', ...Array.from({ length: 100 }, (_, i) => String(i))];
  const results = await Promise.all(ids.map(page));
  for (const [i, result] of results.entries()) {
    assert.deepEqual(result, {
      complete: true,
      content: [['content', `${ids[i]}:a:photo`]],
    });
  }
  assert.equal(index.isCurrent('old'), true);
  providers.length = 0;
  stop.announce();
  await scheduled();
  assert.equal(index.isCurrent('old'), false);
  assert.deepEqual(await page('old'), { complete: true, content: [] });
  assert.equal(index.isCurrent('old'), true);
});

test(
  'a late worker discovers existing providers and waits for a busy window',
  { timeout: 6000 },
  async t => {
    class Channel extends BroadcastChannel {
      postMessage(data) {
        if (data.results) {
          setTimeout(() => super.postMessage(data), 600);
        } else {
          super.postMessage(data);
        }
      }
    }
    const { listen, createPluginIndex } = await loadModule('../src/search.ts', {
      BroadcastChannel: Channel,
      indexedDB: {},
    });
    const stop = listen(
      () => 'workspace',
      () => [provider(() => 'ready')]
    );
    t.after(stop);
    const ready = Promise.withResolvers();
    const index = createPluginIndex('workspace', ready.resolve);
    t.after(() => index.close());
    await ready.promise;
    const texts = [];
    await index.enrich(
      'busy',
      [
        {
          get: () => 'a',
          insert: (_, value) => texts.push(value),
        },
      ],
      1
    );
    assert.deepEqual(texts, ['ready']);
  }
);

test('all renderers contribute within the deadline, once per provider and block', async t => {
  const { renderer, scheduled, page } = await setup(t);
  renderer(() => [provider(() => '')]);
  await scheduled();
  renderer(() => [provider(async () => delay(30, 'answer'))]);
  await scheduled();
  renderer(() => [
    provider(() => 'answer'),
    provider(() => Promise.reject(new Error('failed'))),
    provider(() => new Promise(() => {})),
    provider(() => 'other', 'org.example.other'),
  ]);
  await scheduled();
  const { content } = await page('doc');
  assert.deepEqual(content.sort(), [
    ['content', 'answer'],
    ['content', 'other'],
  ]);
});

test('slow callbacks finish without blocking the first pass or running twice', async t => {
  const { renderer, scheduled, index, page } = await setup(t);
  const late = Promise.withResolvers();
  let calls = 0;
  renderer(() => [
    provider(() => 'fast'),
    provider(() => {
      calls++;
      return late.promise;
    }),
  ]);
  await scheduled();
  assert.deepEqual(await page('doc'), {
    complete: false,
    content: [['content', 'fast']],
  });
  assert.equal(index.isCurrent('doc'), false);
  const next = scheduled();
  late.resolve('slow');
  assert.deepEqual(await next, ['doc']);
  assert.deepEqual(await page('doc'), {
    complete: true,
    content: [
      ['content', 'fast'],
      ['content', 'slow'],
    ],
  });
  assert.equal(index.isCurrent('doc'), true);
  assert.equal(calls, 1);
});

test('a hung callback cannot hide late text or make it survive a document change', async t => {
  const { renderer, scheduled, index, page } = await setup(t);
  const late = Promise.withResolvers();
  let text = late.promise;
  renderer(() => [provider(() => text), provider(() => new Promise(() => {}))]);
  await scheduled();
  assert.deepEqual(await page('doc'), { complete: false, content: [] });
  const next = scheduled();
  late.resolve('late');
  assert.deepEqual(await next, ['doc']);
  assert.deepEqual(await page('doc'), {
    complete: false,
    content: [['content', 'late']],
  });
  text = 'new';
  assert.deepEqual(await page('doc', 2), {
    complete: false,
    content: [['content', 'new']],
  });
  assert.equal(index.isCurrent('doc'), false);
  index.forget('doc');
  text = 'recreated';
  assert.deepEqual((await page('doc', 2)).content, [['content', 'recreated']]);
});

async function controlledIndex(t) {
  let channel;
  const requests = [];
  class Channel {
    constructor() {
      channel = this;
    }

    postMessage(data) {
      if (data.requests) {
        requests.push(data);
      }
    }

    close() {}
  }
  const state = await setup(t, Channel);
  const send = data =>
    channel.onmessage({
      data: { workspace: 'workspace', renderer: 'r', ...data },
    });
  send({ revision: 1 });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  return { ...state, send, requests };
}

test('unfinished search batches expire without retaining or replaying old text', async t => {
  const { index, page, send, requests } = await controlledIndex(t);
  const first = page('doc');
  const reply = {
    key: requests[0].key,
    docId: 'doc',
    results: [{ blockId: 'a', provider: 'one', text: 'first' }],
  };
  send(reply);
  assert.deepEqual(await first, {
    complete: false,
    content: [['content', 'first']],
  });
  t.mock.timers.tick(60_000);
  assert.equal(index.isCurrent('doc'), true);
  const next = page('doc', 2);
  send({ ...reply, complete: true });
  send({ ...reply, key: requests[1].key, complete: true, results: [] });
  assert.deepEqual(await next, { complete: true, content: [] });
});

test('a provider change discards pending text from the previous registration', async t => {
  const { renderer, scheduled, page } = await setup(t);
  const late = Promise.withResolvers();
  const providers = [provider(() => late.promise)];
  const stop = renderer(() => providers);
  await scheduled();
  assert.equal((await page('doc')).complete, false);
  providers[0] = provider(() => 'replacement');
  stop.announce();
  await scheduled();
  late.resolve('obsolete');
  assert.deepEqual(await page('doc'), {
    complete: true,
    content: [['content', 'replacement']],
  });
});

test('evicting a silent renderer invalidates previous matches and pending replies', async t => {
  const { index, page, send, requests, scheduled } = await controlledIndex(t);
  for (const docId of ['old', 'pending']) {
    const result = page(docId);
    send({
      docId,
      key: requests.at(-1).key,
      results: [{ blockId: 'a', provider: 'one', text: 'old match' }],
      complete: docId === 'old',
    });
    assert.deepEqual((await result).content, [['content', 'old match']]);
  }
  assert.equal(index.isCurrent('old'), true);
  const invalidation = scheduled();
  const stalled = page('stalled');
  t.mock.timers.tick(2500);
  await stalled;
  assert.equal(index.isCurrent('old'), false);
  assert.deepEqual(await invalidation, [undefined]);
  assert.deepEqual((await page('pending')).content, []);
  t.mock.timers.tick(1000);
  assert.deepEqual(await page('old'), { complete: true, content: [] });
});

test('a responsive renderer still contributes when another renderer times out', async t => {
  const { page, send, requests } = await controlledIndex(t);
  send({ renderer: 'silent', revision: 1 });
  const result = page('doc');
  send({
    docId: 'doc',
    key: requests[0].key,
    results: [{ blockId: 'a', provider: 'one', text: 'still here' }],
    complete: true,
  });
  t.mock.timers.tick(2500);
  assert.deepEqual((await result).content, [['content', 'still here']]);
});

test('an unresponsive renderer leaves enrichment pending until it answers a recovery probe', async t => {
  let busy = true;
  class Channel extends BroadcastChannel {
    postMessage(data) {
      if (!busy || !data.results) {
        super.postMessage(data);
      }
    }
  }
  const { renderer, scheduled, index, page } = await setup(t, Channel);
  renderer(() => [provider(() => 'recovered')]);
  await scheduled();
  const invalidation = scheduled();
  assert.deepEqual(await page('doc'), { complete: false, content: [] });
  assert.deepEqual(await invalidation, [undefined]);
  assert.equal(index.isCurrent('doc'), false);
  assert.deepEqual(await page('other'), { complete: false, content: [] });
  assert.equal(index.isCurrent('other'), false);
  busy = false;
  await scheduled();
  assert.deepEqual(await page('doc'), {
    complete: true,
    content: [['content', 'recovered']],
  });
  assert.equal(index.isCurrent('doc'), true);
});

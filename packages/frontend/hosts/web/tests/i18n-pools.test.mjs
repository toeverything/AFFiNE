import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createLanguagePoolLoader } from '../src/i18n-pools.js';

function harness(files, baseUrl = 'https://app.example/pkg/i18n/') {
  const installed = new Map();
  const fetched = [];
  const load = createLanguagePoolLoader({
    baseUrl,
    fetchImpl: async url => {
      fetched.push(url.href);
      const body = files[url.pathname.replace('/pkg/i18n/', '')];
      if (body === 'throw') throw new Error('offline');
      return {
        ok: body !== undefined,
        arrayBuffer: async () => new TextEncoder().encode(body ?? '').buffer,
      };
    },
    missing: tag =>
      (tag === 'zh-HK'
        ? ['zh-HK', 'zh-TW', 'extra/zh-HK']
        : tag === 'en'
          ? []
          : [tag]
      ).filter(key => !installed.has(key)),
    install: (code, bytes) => {
      if (new TextDecoder().decode(bytes) === 'bad') return false;
      installed.set(code, bytes.length);
      return true;
    },
  });
  return { load, installed, fetched };
}

void test('the pool loader fetches each missing pool of each catalog once', async () => {
  for (const baseUrl of [
    'https://app.example/pkg/i18n/',
    'https://app.example/pkg/i18n',
  ]) {
    const { load, installed, fetched } = harness(
      { 'zh-HK.pool': 'hk', 'zh-TW.pool': 'tw', 'extra/zh-HK.pool': 'extra' },
      baseUrl
    );
    assert.equal(await load('en'), true);
    assert.deepEqual(fetched, []);
    const [first, second] = await Promise.all([load('zh-HK'), load('zh-HK')]);
    assert.equal(first && second, true);
    assert.deepEqual(fetched, [
      'https://app.example/pkg/i18n/zh-HK.pool',
      'https://app.example/pkg/i18n/zh-TW.pool',
      'https://app.example/pkg/i18n/extra/zh-HK.pool',
    ]);
    assert.deepEqual([...installed.keys()].sort(), [
      'extra/zh-HK',
      'zh-HK',
      'zh-TW',
    ]);
    assert.equal(await load('zh-HK'), true);
    assert.equal(fetched.length, 3);
  }
});

void test('the pool loader keeps en for a missing, broken, unreachable, or unsafe pool', async () => {
  for (const [files, tag] of [
    [{}, 'fr'],
    [{ 'fr.pool': 'bad' }, 'fr'],
    [{ 'fr.pool': 'throw' }, 'fr'],
  ]) {
    const { load, installed } = harness(files);
    assert.equal(await load(tag), false);
    assert.equal(installed.size, 0);
  }
  for (const key of [
    '../fr',
    '/fr',
    'extra/../fr',
    'a\\fr',
    'fr?x',
    'fr#x',
    'Extra/fr',
    'a/b/fr',
    '.',
  ]) {
    const { load, installed, fetched } = harness({});
    assert.equal(await load(key), false, key);
    assert.deepEqual([fetched, installed.size], [[], 0], key);
  }
  const noFetch = createLanguagePoolLoader({
    baseUrl: 'https://app.example/',
    missing: () => ['de'],
    install: () => true,
  });
  assert.equal(await noFetch('de'), false);
});

void test('the pool loader fetches a pool again after a failed or refused load', async () => {
  const fetched = [];
  let calls = 0;
  const load = createLanguagePoolLoader({
    baseUrl: 'https://app.example/pkg/i18n/',
    fetchImpl: url => {
      fetched.push(url.href);
      calls += 1;
      if (calls === 1) throw new Error('sync');
      return Promise.resolve({
        ok: true,
        arrayBuffer: async () => new ArrayBuffer(1),
      });
    },
    missing: tag => [tag],
    install: () => true,
  });
  assert.equal(await load('../fr'), false);
  assert.equal(await load('../fr'), false);
  assert.equal(await load('fr'), false);
  assert.equal(await load('fr'), true);
  assert.deepEqual(fetched, [
    'https://app.example/pkg/i18n/fr.pool',
    'https://app.example/pkg/i18n/fr.pool',
  ]);
});

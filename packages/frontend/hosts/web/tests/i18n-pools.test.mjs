import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createLanguagePoolLoader } from '../src/i18n-pools.js';

function harness(files) {
  const installed = new Map();
  const fetched = [];
  const load = createLanguagePoolLoader({
    baseUrl: 'https://app.example/pkg/i18n/',
    fetchImpl: async url => {
      fetched.push(url.href);
      const body = files[url.pathname.split('/').pop()];
      if (body === 'throw') throw new Error('offline');
      return {
        ok: body !== undefined,
        arrayBuffer: async () => new TextEncoder().encode(body ?? '').buffer,
      };
    },
    missing: tag =>
      (tag === 'zh-HK' ? ['zh-HK', 'zh-TW'] : tag === 'en' ? [] : [tag]).filter(
        code => !installed.has(code)
      ),
    install: (code, bytes) => {
      if (new TextDecoder().decode(bytes) === 'bad') return false;
      installed.set(code, bytes.length);
      return true;
    },
  });
  return { load, installed, fetched };
}

void test('the pool loader fetches each missing pool of a language once', async () => {
  const { load, installed, fetched } = harness({
    'zh-HK.pool': 'hk',
    'zh-TW.pool': 'tw',
  });
  assert.equal(await load('en'), true);
  assert.deepEqual(fetched, []);
  const [first, second] = await Promise.all([load('zh-HK'), load('zh-HK')]);
  assert.equal(first && second, true);
  assert.deepEqual(fetched, [
    'https://app.example/pkg/i18n/zh-HK.pool',
    'https://app.example/pkg/i18n/zh-TW.pool',
  ]);
  assert.deepEqual([...installed.keys()].sort(), ['zh-HK', 'zh-TW']);
  assert.equal(await load('zh-HK'), true);
  assert.equal(fetched.length, 2);
});

void test('the pool loader keeps en when a pool is missing, broken, or unreachable', async () => {
  for (const [files, tag] of [
    [{}, 'fr'],
    [{ 'fr.pool': 'bad' }, 'fr'],
    [{ 'fr.pool': 'throw' }, 'fr'],
  ]) {
    const { load, installed } = harness(files);
    assert.equal(await load(tag), false);
    assert.equal(installed.size, 0);
  }
  const noFetch = createLanguagePoolLoader({
    baseUrl: 'https://app.example/',
    missing: () => ['de'],
    install: () => true,
  });
  assert.equal(await noFetch('de'), false);
});

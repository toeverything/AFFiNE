import assert from 'node:assert/strict';
import { test } from 'node:test';

import { inspectV1 } from '../scripts/yjs-v1-inspect.mjs';

void test('V1 inspection reads the empty document', () => {
  for (const frames of [[], [Uint8Array.of(0, 0)]]) {
    assert.deepEqual(inspectV1(frames).map('blocks'), new Map());
  }
});

void test('V1 inspection applies a delete set that arrives before the item', () => {
  const item = Uint8Array.of(
    1,
    1,
    1,
    0,
    40,
    1,
    1,
    109,
    1,
    107,
    1,
    119,
    1,
    118,
    0
  );
  const deletion = Uint8Array.of(0, 1, 1, 1, 0, 1);
  assert.deepEqual(inspectV1([item]).map('m'), new Map([['k', 'v']]));
  assert.deepEqual(inspectV1([deletion, item, item]).map('m'), new Map());
});

void test('V1 inspection rejects incomplete frames and unknown content', () => {
  for (const [bytes, expected] of [
    [[0], RangeError],
    [[0, 0, 0], /Trailing bytes/],
    [[1, 1, 1, 0, 31, 1, 0], /Unknown Yjs V1 content tag/],
    [[1, 1, 1, 0, 132, 2, 0, 1, 120, 0], /Missing Yjs V1 item/],
    [[1, 1, 1, 0, 4, 1, 4], /Truncated V1 frame/],
  ]) {
    assert.throws(() => inspectV1([Uint8Array.from(bytes)]), expected);
  }
});

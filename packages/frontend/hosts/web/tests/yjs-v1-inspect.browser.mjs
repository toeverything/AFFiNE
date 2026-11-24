import assert from 'node:assert/strict';

import * as Y from 'yjs';

import { inspectV1 } from '../scripts/yjs-v1-inspect.mjs';

const { test } = process.env.VITEST
  ? await import('vitest')
  : await import('node:test');

function fromYjs(map) {
  return new Map(
    [...map].map(([key, value]) => [
      key,
      value instanceof Y.Map
        ? fromYjs(value)
        : value instanceof Y.Text
          ? value.toString()
          : value,
    ])
  );
}

function compare(roots, frames) {
  const oracle = new Y.Doc();
  try {
    for (const frame of frames) Y.applyUpdate(oracle, frame);
    const inspected = inspectV1(frames);
    for (const root of roots) {
      assert.deepEqual(inspected.map(root), fromYjs(oracle.getMap(root)), root);
    }
  } finally {
    oracle.destroy();
  }
}

test('Yjs V1 inspection agrees on snapshots, patches, and deletes', () => {
  const source = new Y.Doc();
  const snapshot = () => Y.encodeStateAsUpdate(source);
  const frames = [];
  source.on('update', update => frames.push(update));
  const blocks = source.getMap('blocks');
  const board = source.getMap('board');
  const page = source.getMap('page');
  const title = new Y.Text('First 🌒 title');
  const paragraph = new Y.Text('paragraph');
  try {
    source.transact(() => {
      board.set('primaryMode', 'page');
      page.set('primaryMode', 'page');
      blocks.set(
        'root',
        new Y.Map([
          ['sys:flavour', 'affine:page'],
          ['prop:title', title],
        ])
      );
      blocks.set(
        'line',
        new Y.Map([
          ['sys:flavour', 'affine:paragraph'],
          ['prop:text', paragraph],
          ['prop:style', { flags: [true, null], position: -2.25 }],
        ])
      );
    });
    const initial = snapshot();
    frames.length = 0;
    source.transact(() => {
      board.set('primaryMode', 'edgeless');
      title.delete(0, 6);
      title.insert(2, ' final');
      title.insert(1, 'x');
      title.delete(1, 1);
      paragraph.insert(0, 'A ');
      paragraph.format(0, 1, { bold: true });
    });
    const updated = snapshot();
    source.transact(() => {
      page.delete('primaryMode');
      blocks.get('line').delete('prop:style');
      blocks.set('tombstone', new Y.Map([['key', 'obsolete']]));
      blocks.delete('tombstone');
      paragraph.delete(1, 1);
    });
    const roots = ['blocks', 'board', 'page'];
    for (const input of [
      [initial, ...frames],
      [...frames, initial],
      [updated, initial, ...frames, updated],
      [Y.mergeUpdates([initial, ...frames])],
      [snapshot()],
    ]) {
      compare(roots, input);
    }
  } finally {
    source.destroy();
  }
});

test('Yjs V1 inspection agrees on concurrent text and map writes', () => {
  const a = new Y.Doc();
  const b = new Y.Doc();
  a.clientID = 10;
  b.clientID = 20;
  try {
    const aRow = a.getMap('row');
    aRow.set('title', new Y.Text('abc'));
    aRow.set('primaryMode', 'page');
    const seed = Y.encodeStateAsUpdate(a);
    const state = Y.encodeStateVector(a);
    Y.applyUpdate(b, seed);
    const bRow = b.getMap('row');
    a.transact(() => {
      aRow.get('title').insert(1, ' low');
      aRow.set('primaryMode', 'page');
    });
    b.transact(() => {
      bRow.get('title').insert(1, ' high');
      bRow.set('primaryMode', 'edgeless');
    });
    const first = Y.encodeStateAsUpdate(a, state);
    const second = Y.encodeStateAsUpdate(b, state);
    compare(['row'], [second, first, seed]);
    compare(['row'], [seed, first, second]);
  } finally {
    a.destroy();
    b.destroy();
  }
});

// PageDocSession emits these frames for a Page with a note and paragraph.
// The first frame is the snapshot. The second changes the title and paragraph.
test('Yjs V1 inspection agrees on a Rust page snapshot and update', () => {
  const frames = [
    `ASWV3a3/4sTMCwAnAQZibG9ja3MEcm9vdAEoAJXdrf/ixMwLAAZzeXM6aWQBdwRyb290KACV3a3/
4sTMCwALc3lzOmZsYXZvdXIBdwthZmZpbmU6cGFnZSgAld2t/+LEzAsAC3N5czp2ZXJzaW9uAX0C
JwCV3a3/4sTMCwAMc3lzOmNoaWxkcmVuACcAld2t/+LEzAsACnByb3A6dGl0bGUCBACV3a3/4sTM
CwUFRHJhZnQnAQZibG9ja3MEbm90ZQEoAJXdrf/ixMwLCwZzeXM6aWQBdwRub3RlKACV3a3/4sTM
CwsLc3lzOmZsYXZvdXIBdwthZmZpbmU6bm90ZSgAld2t/+LEzAsLC3N5czp2ZXJzaW9uAX0BJwCV
3a3/4sTMCwsMc3lzOmNoaWxkcmVuACgAld2t/+LEzAsLCXByb3A6eHl3aAF3DFswLDAsNDk4LDky
XScAld2t/+LEzAsLD3Byb3A6YmFja2dyb3VuZAEoAJXdrf/ixMwLEQRkYXJrAXcHIzI1MjUyNSgA
ld2t/+LEzAsRBWxpZ2h0AXcHI2ZmZmZmZigAld2t/+LEzAsLCnByb3A6aW5kZXgBdwJhMCgAld2t
/+LEzAsLEXByb3A6bG9ja2VkQnlTZWxmAXkoAJXdrf/ixMwLCwtwcm9wOmhpZGRlbgF5KACV3a3/
4sTMCwsQcHJvcDpkaXNwbGF5TW9kZQF3BGJvdGgnAJXdrf/ixMwLCw1wcm9wOmVkZ2VsZXNzAScA
ld2t/+LEzAsYBXN0eWxlASgAld2t/+LEzAsZDGJvcmRlclJhZGl1cwF9CCgAld2t/+LEzAsZCmJv
cmRlclNpemUBfQQoAJXdrf/ixMwLGQtib3JkZXJTdHlsZQF3BG5vbmUoAJXdrf/ixMwLGQpzaGFk
b3dUeXBlAXcYLS1hZmZpbmUtbm90ZS1zaGFkb3ctYm94CACV3a3/4sTMCwQBdwRub3RlJwEGYmxv
Y2tzBGxpbmUBKACV3a3/4sTMCx8Gc3lzOmlkAXcEbGluZSgAld2t/+LEzAsfC3N5czpmbGF2b3Vy
AXcQYWZmaW5lOnBhcmFncmFwaCgAld2t/+LEzAsfC3N5czp2ZXJzaW9uAX0BJwCV3a3/4sTMCx8M
c3lzOmNoaWxkcmVuACgAld2t/+LEzAsfCXByb3A6dHlwZQF3BHRleHQnAJXdrf/ixMwLHwlwcm9w
OnRleHQCBACV3a3/4sTMCyUIT2xkIGJvZHkoAJXdrf/ixMwLHw5wcm9wOmNvbGxhcHNlZAF5CACV
3a3/4sTMCw8BdwRsaW5lAA==`,
    `AQKV3a3/4sTMCzCEld2t/+LEzAsKC0ZpbmFsIHRpdGxlxJXdrf/ixMwLKJXdrf/ixMwLKQRLZXB0
AZXdrf/ixMwLAgYFJgM=`,
  ].map(frame => Buffer.from(frame, 'base64'));
  const oracle = new Y.Doc();
  try {
    for (const frame of frames) Y.applyUpdate(oracle, frame);
    const jsBlocks = oracle.getMap('blocks');
    const nodeBlocks = inspectV1(frames).map('blocks');
    for (const [id, field, expected] of [
      ['root', 'prop:title', 'Final title'],
      ['line', 'prop:text', 'Kept body'],
    ]) {
      const actual = jsBlocks.get(id).get(field).toString();
      assert.equal(actual, expected);
      assert.equal(nodeBlocks.get(id).get(field), actual);
    }
  } finally {
    oracle.destroy();
  }
});

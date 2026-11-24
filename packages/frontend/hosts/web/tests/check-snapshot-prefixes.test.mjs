// @ts-check

import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  extractWasmDataSegments,
  scanWasmDataPrefixes,
  verifySourcePrefixes,
  ZERO_IN_PRODUCTION,
} from '../../../scripts/check-snapshot-prefixes.mjs';

/**
 * Encodes an unsigned integer as LEB128.
 *
 * @param {number} value
 * @returns {number[]}
 */
function encodeU32Leb(value) {
  const out = [];
  let v = value >>> 0;
  do {
    let byte = v & 0x7f;
    v >>>= 7;
    if (v !== 0) byte |= 0x80;
    out.push(byte);
  } while (v !== 0);
  return out;
}

/**
 * Encodes a signed i32 as LEB128.
 *
 * @param {number} value
 * @returns {number[]}
 */
function encodeI32Leb(value) {
  const out = [];
  let v = value | 0;
  let more = true;
  while (more) {
    let byte = v & 0x7f;
    v >>= 7;
    if ((v === 0 && (byte & 0x40) === 0) || (v === -1 && (byte & 0x40) !== 0)) {
      more = false;
    } else {
      byte |= 0x80;
    }
    out.push(byte);
  }
  return out;
}

/**
 * Builds a Wasm section byte array.
 *
 * @param {number} id
 * @param {number[]} payload
 * @returns {number[]}
 */
function buildSection(id, payload) {
  return [id, ...encodeU32Leb(payload.length), ...payload];
}

/**
 * Builds a Wasm custom section (ID 0).
 *
 * @param {string} name
 * @param {string} body
 * @returns {number[]}
 */
function buildCustomSection(name, body) {
  const nameBytes = Array.from(Buffer.from(name, 'utf8'));
  const bodyBytes = Array.from(Buffer.from(body, 'utf8'));
  return buildSection(0, [
    ...encodeU32Leb(nameBytes.length),
    ...nameBytes,
    ...bodyBytes,
  ]);
}

/**
 * Builds a Wasm Section 11 (Data) from segment descriptors.
 *
 * @param {Array<{ mode: 0 | 1 | 2, offset?: number, memIdx?: number, data: string | Uint8Array }>} segments
 * @returns {number[]}
 */
function buildDataSection(segments) {
  const body = [...encodeU32Leb(segments.length)];
  for (const seg of segments) {
    body.push(...encodeU32Leb(seg.mode));
    if (seg.mode === 0) {
      // i32.const <offset> end
      body.push(0x41, ...encodeI32Leb(seg.offset ?? 0), 0x0b);
    } else if (seg.mode === 2) {
      body.push(
        ...encodeU32Leb(seg.memIdx ?? 0),
        0x41,
        ...encodeI32Leb(seg.offset ?? 0),
        0x0b
      );
    }
    const raw =
      typeof seg.data === 'string'
        ? Array.from(Buffer.from(seg.data, 'utf8'))
        : Array.from(seg.data);
    body.push(...encodeU32Leb(raw.length), ...raw);
  }
  return buildSection(11, body);
}

/**
 * Builds a complete Wasm module binary.
 *
 * @param {number[][]} sections
 * @returns {Uint8Array}
 */
function buildWasm(sections) {
  const bytes = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
  for (const section of sections) {
    bytes.push(...section);
  }
  return Uint8Array.from(bytes);
}

await test('passes on clean Section 11 segments with 0x0b offset', () => {
  // Offset 11 (0x0b) verifies const-expr skipping does not stop early on a literal 0x0b byte.
  const wasm = buildWasm([
    buildDataSection([
      { mode: 0, offset: 11, data: 'hello world' },
      { mode: 1, data: 'clean passive payload' },
      { mode: 2, memIdx: 1, offset: 64, data: 'clean active mem1 payload' },
    ]),
  ]);

  const parsed = extractWasmDataSegments(wasm);
  assert.equal(parsed.segments.length, 3);
  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, true);
  assert.deepEqual(result.hits, []);
  assert.equal(result.segmentCount, 3);
  assert.match(result.sha256, /^[0-9a-f]{64}$/);
});

await test('fails on active data segment hit with index and offset', () => {
  const wasm = buildWasm([
    buildDataSection([
      { mode: 0, offset: 0, data: 'clean' },
      {
        mode: 0,
        offset: 32,
        data: 'abc edgeless.surface.rect def edgeless.surface.line',
      },
    ]),
  ]);

  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, false);
  assert.deepEqual(result.hits, [
    {
      prefix: 'edgeless.surface.',
      count: 2,
      firstSegment: 1,
      firstOffset: 4,
    },
  ]);
});

await test('fails on passive data segment hit', () => {
  const wasm = buildWasm([
    buildDataSection([
      { mode: 1, data: 'prefix overlay.slash_menu.item.h1 suffix' },
    ]),
  ]);

  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, false);
  assert.deepEqual(result.hits, [
    {
      prefix: 'overlay.slash_menu.item.',
      count: 1,
      firstSegment: 0,
      firstOffset: 7,
    },
    {
      prefix: 'overlay.slash_menu',
      count: 1,
      firstSegment: 0,
      firstOffset: 7,
    },
  ]);
});

await test('catches bare container IDs and Slice 9A ratchet prefixes', () => {
  const wasm = buildWasm([
    buildDataSection([
      {
        mode: 0,
        offset: 0,
        data: 'overlay.bookmark_toolbar\0overlay.table_hover.add_col\0chrome.edgeless_element_toolbar.opacity\0edgeless.handle.rotate_ne',
      },
    ]),
  ]);

  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, false);
  assert.deepEqual(
    result.hits.map(hit => hit.prefix),
    [
      'overlay.bookmark_toolbar',
      'overlay.table_hover.',
      'chrome.edgeless_element_toolbar.',
      'edgeless.handle.rotate_',
      'chrome.edgeless_element_toolbar',
    ]
  );
});

await test('ignores matching strings in custom sections', () => {
  const wasm = buildWasm([
    buildCustomSection(
      'name',
      'edgeless.surface.box page.presence.1 overlay.linked_doc_menu.journal.0'
    ),
    buildDataSection([{ mode: 0, offset: 0, data: 'clean data payload' }]),
  ]);

  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, true);
  assert.deepEqual(result.hits, []);
});

await test('ignores prefixes split across two data segments', () => {
  const wasm = buildWasm([
    buildDataSection([
      { mode: 0, offset: 0, data: 'edgeless.sur' },
      { mode: 0, offset: 12, data: 'face.box' },
    ]),
  ]);

  const result = scanWasmDataPrefixes(wasm);
  assert.equal(result.ok, true);
  assert.deepEqual(result.hits, []);
});

await test('rejects malformed or missing Data sections', () => {
  const cases = [
    ['missing Data section', buildWasm([buildCustomSection('name', 'clean')])],
    ['empty Data section payload', buildWasm([buildSection(11, [])])],
    ['zero Data segments', buildWasm([buildDataSection([])])],
    [
      'empty Data segment payloads',
      buildWasm([buildDataSection([{ mode: 1, data: '' }])]),
    ],
    ['bad magic header', Uint8Array.from([0x00, 0x00, 0x00, 0x00, 1, 0, 0, 0])],
    [
      'truncated LEB128 section length',
      Uint8Array.from([0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 11, 0x80]),
    ],
    [
      'section length out of bounds',
      Uint8Array.from([0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 11, 0x10, 0x01]),
    ],
  ];

  for (const [label, bytes] of cases) {
    assert.throws(
      () => scanWasmDataPrefixes(bytes),
      Error,
      `Expected error for case: ${label}`
    );
  }
});

await test('verifies source liveness and catches missing prefixes', () => {
  const live = verifySourcePrefixes();
  assert.equal(
    live.ok,
    true,
    `Missing prefixes in repo: ${live.missing.join(', ')}`
  );
  assert.equal(Object.keys(live.counts).length, ZERO_IN_PRODUCTION.length);

  const dir = mkdtempSync(join(tmpdir(), 'snapshot-prefix-src-'));
  try {
    const srcDir = join(dir, 'blocksuite', 'crates', 'demo', 'src');
    mkdirSync(srcDir, { recursive: true });
    writeFileSync(
      join(srcDir, 'lib.rs'),
      'const A: &str = "edgeless.surface.";\n'
    );

    const missing = verifySourcePrefixes({
      repoRoot: dir,
      prefixes: ['edgeless.surface.', 'nonexistent.prefix.'],
    });
    assert.equal(missing.ok, false);
    assert.deepEqual(missing.missing, ['nonexistent.prefix.']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

await test('source liveness ignores prefixes in test modules', () => {
  const dir = mkdtempSync(join(tmpdir(), 'snapshot-prefix-tests-'));
  try {
    const srcDir = join(dir, 'blocksuite', 'crates', 'demo', 'src');
    mkdirSync(join(srcDir, 'tests'), { recursive: true });
    const files = {
      'lib.rs': [
        'mod hit_test;',
        'mod paint;',
        '#[cfg(test)]',
        'mod tests;',
        '#[cfg(all(test, feature = "harness"))]',
        'mod helpers {',
        '    const H: &str = "edgeless.note.";',
        '}',
        "pub fn after() -> &'static str {",
        '    "edgeless.frame."',
        '}',
      ],
      'hit_test.rs': ['const S: &str = "overlay.slash_menu.item.";'],
      'paint.rs': [
        'const P: &str = "edgeless.surface.";',
        '#[cfg(test)]',
        'mod tests {',
        '    #[test]',
        '    fn prefix() {',
        '        assert_eq!(super::P, "edgeless.surface.");',
        '        assert_ne!(super::P, "edgeless.text.");',
        '    }',
        '}',
      ],
      'tests.rs': ['mod nested;', 'const T: &str = "edgeless.block.";'],
      'tests/nested.rs': ['const N: &str = "page.presence.";'],
    };
    for (const [name, lines] of Object.entries(files)) {
      writeFileSync(join(srcDir, name), lines.join('\n') + '\n');
    }

    const result = verifySourcePrefixes({
      repoRoot: dir,
      prefixes: [
        'edgeless.surface.',
        'edgeless.frame.',
        'overlay.slash_menu.item.',
        'edgeless.note.',
        'edgeless.text.',
        'edgeless.block.',
        'page.presence.',
      ],
    });
    assert.equal(result.scannedFiles, 3);
    assert.deepEqual(result.counts, {
      'edgeless.surface.': 1,
      'edgeless.frame.': 1,
      'overlay.slash_menu.item.': 1,
      'edgeless.note.': 0,
      'edgeless.text.': 0,
      'edgeless.block.': 0,
      'page.presence.': 0,
    });
    assert.deepEqual(result.missing, [
      'edgeless.note.',
      'edgeless.text.',
      'edgeless.block.',
      'page.presence.',
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

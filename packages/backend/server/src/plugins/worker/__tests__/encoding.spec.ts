import assert from 'node:assert/strict';

import test from 'ava';

import type { LinkPreviewResponse } from '../types';
import { decodeWithCharset } from '../utils/encoding';

for (const [name, prefix, headers] of [
  [
    'HTTP charset',
    '<html lang="de"><body>',
    { 'Content-Type': 'text/html; charset=windows-1252' },
  ],
  [
    'HTML5 meta charset',
    '<html lang="de"><meta charset="windows-1252"><body>',
    {},
  ],
  [
    'legacy meta charset',
    '<html><meta http-equiv="Content-Type" content="text/html; Charset=windows-1252"><body>',
    {},
  ],
  [
    'meta charset when HTTP charset is unsupported',
    '<html><meta charset="windows-1252"><body>',
    { 'Content-Type': 'text/html; charset=unknown' },
  ],
  [
    'later meta charset when earlier charset declarations are unsupported',
    '<html><meta charset="unknown"><meta http-equiv="Content-Type" content="text/html; charset=windows-1252"><body>',
    { 'Content-Type': 'text/html; charset=unknown' },
  ],
] as const) {
  test(`link preview decodes ${name}`, async t => {
    const body = Buffer.concat([
      Buffer.from(prefix),
      Buffer.from([0x63, 0x61, 0x66, 0xe9]),
      Buffer.from('</body></html>'),
    ]);
    const metadata: LinkPreviewResponse = { url: 'https://example.com' };
    const decoded = await decodeWithCharset(
      new Response(body, { headers }),
      metadata
    );
    assert.ok((await decoded.text()).includes('café'));
    assert.equal(metadata.charset, 'windows-1252');
    t.pass();
  });
}

test('link preview keeps undeclared UTF-8 without treating lang as a charset', async t => {
  const metadata: LinkPreviewResponse = { url: 'https://example.com' };
  const html = '<html lang="de"><body>café 日本語</body></html>';
  const decoded = await decodeWithCharset(
    new Response(Buffer.from(html)),
    metadata
  );
  assert.equal(await decoded.text(), html);
  assert.equal(metadata.charset, undefined);
  t.pass();
});

test('HTTP charset takes precedence over a conflicting meta charset', async t => {
  const metadata: LinkPreviewResponse = { url: 'https://example.com' };
  const html = '<meta charset="windows-1252"><p>日本語</p>';
  const decoded = await decodeWithCharset(
    new Response(html, {
      headers: { 'Content-Type': 'text/html; charset="UTF-8"' },
    }),
    metadata
  );
  assert.equal(await decoded.text(), html);
  assert.equal(metadata.charset, 'utf-8');
  t.pass();
});

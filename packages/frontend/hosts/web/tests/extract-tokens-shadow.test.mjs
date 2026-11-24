// @ts-check

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  formatF32,
  formatShadowLayer,
  parseShadowLayers,
} from '../../../../ui/tokens/extract-tokens.mjs';

void test('formatF32 emits valid Rust f32 literals for scientific notation and rejects non-finite or out-of-range f32 values', () => {
  assert.equal(formatF32(0.0000001, '--test-shadow'), '1e-7_f32');
  assert.equal(formatF32(-0, '--test-shadow'), '0.0_f32');
  assert.equal(formatF32(12, '--test-shadow'), '12.0_f32');
  assert.equal(formatF32(0.14, '--test-shadow'), '0.14_f32');
  assert.throws(() => formatF32(Number.NaN, '--test-shadow'), /--test-shadow/);
  assert.throws(
    () => formatF32(Number.POSITIVE_INFINITY, '--test-shadow'),
    /--test-shadow/
  );
  assert.throws(
    () => formatF32(1e39, '--affine-overflow-shadow'),
    /--affine-overflow-shadow/
  );
  const overflowLayers = parseShadowLayers(
    '0px 1e39px 0px #000',
    '--affine-overflow-shadow'
  );
  assert.throws(
    () => formatShadowLayer(overflowLayers[0], '--affine-overflow-shadow'),
    /--affine-overflow-shadow/
  );
});

void test('extract-tokens.mjs runs CLI main() even when invoked through a symlink', () => {
  const tmp = mkdtempSync(join(tmpdir(), 'affine-extract-tokens-symlink-'));
  try {
    const targetScript = resolve(
      fileURLToPath(
        new URL('../../../../ui/tokens/extract-tokens.mjs', import.meta.url)
      )
    );
    const linkScript = join(tmp, 'extract-tokens-link.mjs');
    symlinkSync(targetScript, linkScript);

    const res = spawnSync(process.execPath, [linkScript, '--unknown-flag'], {
      encoding: 'utf8',
    });
    assert.notEqual(
      res.status,
      0,
      'symlink invocation must execute CLI main() and fail non-zero on --unknown-flag'
    );
    assert.match(res.stderr || '', /--unknown-flag/);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

void test('parseShadowLayers rejects malformed numeric tokens without silent parseFloat truncation', () => {
  assert.throws(
    () =>
      parseShadowLayers(
        '0px 4px 8px rgba(1..2, 0, 0, .14)',
        '--affine-broken-shadow'
      ),
    err => {
      const msg = String(err?.message || err);
      assert.match(msg, /--affine-broken-shadow/);
      return true;
    }
  );
  assert.throws(
    () =>
      parseShadowLayers(
        '0px 4px 8px rgba(10, 20, 30, 0.1.2)',
        '--affine-broken-alpha'
      ),
    /--affine-broken-alpha/
  );
});

void test('parseShadowLayers preserves fractional RGB channel precision without rounding', () => {
  const layers = parseShadowLayers(
    '0px 2px 4px rgba(12.5, 18, 255, .0000001)',
    '--affine-fractional-shadow'
  );
  assert.equal(layers.length, 1);
  const rendered = formatShadowLayer(layers[0], '--affine-fractional-shadow');
  assert.match(rendered, /r: 12\.5_f32 \/ 255\.0_f32/);
  assert.match(rendered, /g: 18\.0_f32 \/ 255\.0_f32/);
  assert.match(rendered, /b: 255\.0_f32 \/ 255\.0_f32/);
  assert.match(rendered, /a: 1e-7_f32/);
});

void test('parseShadowLayers rejects negative blur radius while preserving negative spread radius', () => {
  assert.throws(
    () => parseShadowLayers('0px 0px -2px #000', '--affine-neg-blur-shadow'),
    err => {
      const msg = String(err?.message || err);
      assert.match(msg, /--affine-neg-blur-shadow/);
      assert.match(msg, /blur/i);
      return true;
    }
  );

  const layers = parseShadowLayers(
    '0px 4px 6px -3px rgba(66, 65, 73, .1), 0px 10px 12px -2px rgba(66, 65, 73, .1)',
    '--affine-float-button-shadow-1'
  );
  assert.equal(layers.length, 2);
  assert.equal(layers[0].blur_radius, 6);
  assert.equal(layers[0].spread_radius, -3);
  assert.equal(layers[1].blur_radius, 12);
  assert.equal(layers[1].spread_radius, -2);
});

void test('parseShadowLayers handles unset, inset omission, 3-layer paper shadow, and hex alpha', () => {
  assert.deepEqual(
    parseShadowLayers('unset', '--affine-button-inner-shadow'),
    []
  );

  const popover = parseShadowLayers(
    '0px 0px 30px rgba(75, 75, 75, .2), 0px 0px 4px rgba(75, 75, 75, .3), inset 0px 0px 0px rgba(227, 226, 228, 1)',
    '--affine-popover-shadow'
  );
  assert.equal(popover.length, 2);

  const toolbar = parseShadowLayers(
    '0px 6px 16px #00000024',
    '--affine-toolbar-shadow'
  );
  assert.equal(toolbar.length, 1);
  assert.equal(
    formatShadowLayer(toolbar[0], '--affine-toolbar-shadow'),
    'ShadowLayer { offset_x: 0.0_f32, offset_y: 6.0_f32, blur_radius: 16.0_f32, spread_radius: 0.0_f32, r: 0.0_f32 / 255.0_f32, g: 0.0_f32 / 255.0_f32, b: 0.0_f32 / 255.0_f32, a: 36.0_f32 / 255.0_f32 }'
  );
});

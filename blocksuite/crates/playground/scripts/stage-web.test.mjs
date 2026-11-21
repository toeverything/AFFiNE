import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';

import { buildWorkerAssetsMap, WORKER_KINDS } from './stage-web.mjs';

test('standalone staging registers nine fonts and stages preview workers with or without --out', t => {
  const workDir = mkdtempSync(join(realpathSync(tmpdir()), 'stage-web-test-'));
  t.after(() => rmSync(workDir, { recursive: true, force: true }));
  const playgroundDir = join(workDir, 'blocksuite', 'crates', 'playground');
  const defaultDir = join(playgroundDir, 'web');
  const scriptDir = join(playgroundDir, 'scripts');
  const wasmDir = join(workDir, 'wasm');
  mkdirSync(defaultDir, { recursive: true });
  mkdirSync(scriptDir);
  mkdirSync(wasmDir);
  symlinkSync(
    fileURLToPath(new URL('../../../../packages', import.meta.url)),
    join(workDir, 'packages'),
    'dir'
  );
  for (const file of ['index.html', 'preview-workers.js']) {
    copyFileSync(new URL(`../web/${file}`, import.meta.url), join(defaultDir, file));
  }
  const entry = join(scriptDir, 'stage-web.mjs');
  copyFileSync(new URL('./stage-web.mjs', import.meta.url), entry);
  for (const kind of WORKER_KINDS) {
    writeFileSync(join(wasmDir, `${kind}.wasm`), new Uint8Array([0, 97, 115, 109]));
  }

  const customDir = join(workDir, 'out');
  const outputs = [[defaultDir, []], [customDir, ['--out', customDir]]];
  for (const [outDir, options] of outputs) {
    const report = execFileSync(process.execPath, [entry, wasmDir, ...options], { encoding: 'utf8' });
    assert.match(report, /4 \.wasm files and 9 fonts/);
    const html = readFileSync(join(outDir, 'index.html'), 'utf8');
    assert.match(html, /frame-src blob: about:;/);
    assert.ok(!html.includes('allow-same-origin'));

    const fontSetup = Array.from(
      html.matchAll(/const (?:DEFAULT_FONT_URLS|DEFAULT_EDITOR_FONT_URLS|fontUrls) = \[[\s\S]*?\];/g),
      match => match[0]
    ).join('\n');
    const window = {};
    for (const [, script] of html.matchAll(/<script>([\s\S]*?)<\/script>/g)) {
      runInNewContext(script, { window });
    }
    const resolveFonts = () => Array.from(runInNewContext(`${fontSetup}\nfontUrls`, { window }));
    const urls = resolveFonts();
    assert.equal(urls.length, 9, outDir);
    assert.equal(new Set(urls).size, 9, outDir);
    assert.deepEqual(urls.filter(url => url.includes('/SourceSerif4-')), [
      './assets/fonts/SourceSerif4-VariableFont_opsz,wght.ttf',
      './assets/fonts/SourceSerif4-Italic-VariableFont_opsz,wght.ttf',
    ]);
    for (const url of urls) {
      assert.ok(existsSync(join(outDir, url)), `missing ${url} in ${outDir}`);
    }

    for (const override of [[], ['./custom-serif.ttf']]) {
      window.__AFFINE_EDITOR_FONT_ASSETS__ = override;
      assert.deepEqual(resolveFonts(), [...urls.slice(0, 7), ...override]);
    }

    if (outDir === customDir) {
      assert.deepEqual({ ...window.__AFFINE_WORKER_ASSETS__ }, buildWorkerAssetsMap());
    }
    for (const kind of WORKER_KINDS) {
      assert.ok(existsSync(join(outDir, 'workers', `${kind}-worker.js`)));
      assert.ok(existsSync(join(outDir, 'workers', `${kind}-worker.wasm`)));
    }
  }
});

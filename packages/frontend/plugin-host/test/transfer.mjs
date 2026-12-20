import assert from 'node:assert/strict';
import { resolve } from 'node:path';

import { build } from 'esbuild';
import { chromium } from 'playwright';
const { outputFiles } = await build({
  entryPoints: [resolve(import.meta.dirname, 'fixtures/transfer.mjs')],
  bundle: true,
  format: 'iife',
  write: false,
  define: { 'process.env.NODE_ENV': '"production"' },
  tsconfigRaw: {
    compilerOptions: {
      experimentalDecorators: true,
      useDefineForClassFields: false,
    },
  },
});
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  page.on('console', m => {
    if (m.type() === 'error') {
      console.error(m.text());
    }
  });
  await page.addScriptTag({ content: outputFiles[0].text });
  const result = await page.evaluate(() => window.test());
  console.log('BlockSuite snapshot, clipboard and deletion:', result);
  assert.deepEqual(result, {
    imported: 42,
    pasted: 42,
    deleted: true,
    restored: 7,
    original: 42,
    updates: 1,
  });
} finally {
  await browser.close();
}

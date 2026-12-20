import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

// Keep packages external so the tests and the host use the same Yjs classes.
const require = createRequire(import.meta.url);
export const Y = require('yjs');

export async function loadModule(path, globals = {}) {
  const { outputFiles } = await build({
    entryPoints: [fileURLToPath(new URL(path, import.meta.url))],
    format: 'cjs',
    platform: 'node',
    bundle: true,
    packages: 'external',
    // Both workspace packages expose TypeScript sources to their consumers.
    alias: {
      '@affine/i18n': require.resolve('@affine/i18n'),
      '@affine/debug': require.resolve('@affine/debug'),
    },
    write: false,
  });
  const module = { exports: {} };
  const evaluate = new Function(
    'module',
    'require',
    ...Object.keys(globals),
    outputFiles[0].text
  );
  evaluate(module, require, ...Object.values(globals));
  return module.exports;
}

import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

import { build } from 'esbuild';

// The tests and the host must use the same Yjs classes.
const require = createRequire(import.meta.url);
export const Y = require('yjs');

export async function loadModule(path, globals = {}, mocks = {}) {
  const { outputFiles } = await build({
    entryPoints: [fileURLToPath(new URL(path, import.meta.url))],
    format: 'cjs',
    platform: 'node',
    bundle: true,
    external: ['yjs', ...Object.keys(mocks)],
    write: false,
  });
  const module = { exports: {} };
  const evaluate = new Function(
    'module',
    'require',
    ...Object.keys(globals),
    outputFiles[0].text
  );
  const load = name =>
    Object.hasOwn(mocks, name) ? mocks[name] : require(name);
  evaluate(module, load, ...Object.values(globals));
  return module.exports;
}

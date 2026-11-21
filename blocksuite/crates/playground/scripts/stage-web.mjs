#!/usr/bin/env node
// @ts-check

// Stages standalone `playground/web` (`pkg/playground.{js,_bg.wasm}`),
// shared Web Worker preview scripts (`wasm-scalar-rpc.js`,
// `workers/preview-worker-core.js`, `workers/*-worker.js`), built preview
// Wasm binaries (`workers/*-worker.wasm`), and `ui-tokens` and Source Serif 4 fonts
// (`assets/fonts/*.ttf`), injects `window.__AFFINE_WORKER_ASSETS__` with all
// four worker script + Wasm mappings into staged `index.html` when staging to
// an external `--out` directory, and verifies all relative ESM imports resolve.

import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const PLAYGROUND_ROOT = resolve(fileURLToPath(new URL('..', import.meta.url)));
const REPO_ROOT = resolve(PLAYGROUND_ROOT, '../../..');
const HOST_WEB_SRC = join(REPO_ROOT, 'packages/frontend/hosts/web/src');
const FONTS_SRC = join(REPO_ROOT, 'packages/ui/tokens/fonts');
const SERIF_SRC = join(REPO_ROOT, 'packages/frontend/component/src/fonts/source-serif-4');
const SERIF_FILES = [
  'SourceSerif4-VariableFont_opsz,wght.ttf',
  'SourceSerif4-Italic-VariableFont_opsz,wght.ttf',
];
const DEFAULT_WEB_DIR = join(PLAYGROUND_ROOT, 'web');

export const WORKER_KINDS = /** @type {const} */ (['math', 'pdf', 'mermaid', 'typst']);

/**
 * Build the complete 8-key `window.__AFFINE_WORKER_ASSETS__` mapping for all
 * four preview workers (`math`, `pdf`, `mermaid`, `typst`).
 *
 * @param {string} [scriptPrefix]
 * @param {string} [wasmPrefix]
 */
export function buildWorkerAssetsMap(
  scriptPrefix = './workers',
  wasmPrefix = './workers'
) {
  return {
    mathScript: `${scriptPrefix}/math-worker.js`,
    mathWasm: `${wasmPrefix}/math-worker.wasm`,
    pdfScript: `${scriptPrefix}/pdf-worker.js`,
    pdfWasm: `${wasmPrefix}/pdf-worker.wasm`,
    mermaidScript: `${scriptPrefix}/mermaid-worker.js`,
    mermaidWasm: `${wasmPrefix}/mermaid-worker.wasm`,
    typstScript: `${scriptPrefix}/typst-worker.js`,
    typstWasm: `${wasmPrefix}/typst-worker.wasm`,
  };
}

/**
 * Inject `window.__AFFINE_WORKER_ASSETS__` before `<script type="module">` in
 * `playground/web/index.html` without overwriting host-provided overrides.
 *
 * @param {string} html
 * @param {Record<string, string>} [assets]
 */
export function injectWorkerAssetsHtml(html, assets = buildWorkerAssetsMap()) {
  const marker = '<script type="module">';
  const idx = html.indexOf(marker);
  if (idx < 0) {
    throw new Error(`playground index.html missing ${marker}`);
  }
  const snippet = `<script>window.__AFFINE_WORKER_ASSETS__ = Object.assign(${JSON.stringify(
    assets
  )}, window.__AFFINE_WORKER_ASSETS__ || {});</script>\n    `;
  return `${html.slice(0, idx)}${snippet}${html.slice(idx)}`;
}

/**
 * Stage standalone playground web assets into `outDir`.
 *
 * @param {{ sourceDir?: string, outDir?: string }} [options]
 */
export function stagePlaygroundWeb(options = {}) {
  const SOURCE_DIR = resolve(options.sourceDir ?? '/tmp/preview-wasm');
  const WEB_DIR = resolve(options.outDir ?? DEFAULT_WEB_DIR);
  const WORKER_FILES = [
    'preview-worker-core.js',
    ...WORKER_KINDS.map(k => `${k}-worker.js`),
  ];

  const pkgSrc = join(SOURCE_DIR, 'pkg');
  const pkgDst = join(WEB_DIR, 'pkg');
  if (
    existsSync(join(pkgSrc, 'playground.js')) &&
    existsSync(join(pkgSrc, 'playground_bg.wasm'))
  ) {
    mkdirSync(pkgDst, { recursive: true });
    copyFileSync(join(pkgSrc, 'playground.js'), join(pkgDst, 'playground.js'));
    copyFileSync(
      join(pkgSrc, 'playground_bg.wasm'),
      join(pkgDst, 'playground_bg.wasm')
    );
    const snippetsSrc = join(pkgSrc, 'snippets');
    if (existsSync(snippetsSrc)) {
      cpSync(snippetsSrc, join(pkgDst, 'snippets'), { recursive: true });
    }
  }

  mkdirSync(WEB_DIR, { recursive: true });
  const rpcSrc = join(HOST_WEB_SRC, 'wasm-scalar-rpc.js');
  if (!existsSync(rpcSrc)) {
    throw new Error(`Missing shared worker RPC helper: ${rpcSrc}`);
  }
  copyFileSync(rpcSrc, join(WEB_DIR, 'wasm-scalar-rpc.js'));

  const workersDst = join(WEB_DIR, 'workers');
  mkdirSync(workersDst, { recursive: true });

  for (const fileName of WORKER_FILES) {
    const scriptSrc = join(HOST_WEB_SRC, 'workers', fileName);
    if (!existsSync(scriptSrc)) {
      throw new Error(`Missing worker script: ${scriptSrc}`);
    }
    copyFileSync(scriptSrc, join(workersDst, fileName));
  }

  let stagedWasmCount = 0;
  for (const kind of WORKER_KINDS) {
    const wasmSrc = join(SOURCE_DIR, `${kind}.wasm`);
    if (existsSync(wasmSrc)) {
      copyFileSync(wasmSrc, join(workersDst, `${kind}-worker.wasm`));
      stagedWasmCount += 1;
    }
  }

  const fontsDst = join(WEB_DIR, 'assets', 'fonts');
  mkdirSync(fontsDst, { recursive: true });
  const fontFiles = readdirSync(FONTS_SRC, { recursive: true }).filter(rel =>
    rel.endsWith('.ttf')
  );
  for (const rel of fontFiles) {
    copyFileSync(join(FONTS_SRC, rel), join(fontsDst, basename(rel)));
  }

  for (const name of SERIF_FILES) {
    copyFileSync(join(SERIF_SRC, name), join(fontsDst, name));
  }

  if (WEB_DIR !== DEFAULT_WEB_DIR) {
    copyFileSync(
      join(DEFAULT_WEB_DIR, 'preview-workers.js'),
      join(WEB_DIR, 'preview-workers.js')
    );
    const srcHtml = readFileSync(join(DEFAULT_WEB_DIR, 'index.html'), 'utf8');
    writeFileSync(join(WEB_DIR, 'index.html'), injectWorkerAssetsHtml(srcHtml), 'utf8');
  }

  const stagedJsFiles = [
    join(WEB_DIR, 'wasm-scalar-rpc.js'),
    ...WORKER_FILES.map(f => join(workersDst, f)),
  ];
  const importRe =
    /(?:from\s+|import\s*\()\s*['"](\.\.?\/[^'"]+)['"]/g;
  for (const jsPath of stagedJsFiles) {
    const src = readFileSync(jsPath, 'utf8');
    for (const match of src.matchAll(importRe)) {
      const target = resolve(dirname(jsPath), match[1]);
      if (!existsSync(target)) {
        throw new Error(
          `Unresolved relative ESM import '${match[1]}' in ${jsPath} -> ${target}`
        );
      }
    }
  }

  return {
    webDir: WEB_DIR,
    stagedWasmCount,
    fontCount: fontFiles.length + SERIF_FILES.length,
  };
}

if (
  process.argv[1] &&
  resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url))
) {
  const args = process.argv.slice(2);
  let sourceDir = '/tmp/preview-wasm';
  let outDir = DEFAULT_WEB_DIR;
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === '--out' && args[i + 1]) {
      outDir = args[i + 1];
      i += 1;
    } else if (!args[i].startsWith('--')) {
      sourceDir = args[i];
    }
  }
  const result = stagePlaygroundWeb({ sourceDir, outDir });
  console.log(
    `Staged worker scripts, ${result.stagedWasmCount} .wasm files and ${result.fontCount} fonts into ${result.webDir}`
  );
}

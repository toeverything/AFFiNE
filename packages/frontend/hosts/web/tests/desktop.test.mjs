import assert from 'node:assert/strict';
import { createHash, randomFillSync } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { deflateSync } from 'node:zlib';

import { createDesktopCloud } from '../desktop/cloud.js';
import { installDesktopExternalDrop } from '../desktop/external-drop.js';
import {
  openSearchCache,
  SEARCH_CACHE_DB,
  SEARCH_CACHE_STORE,
} from '../desktop/search-client.js';
import {
  clearDesktopSplit,
  createDesktopSearch,
  DESKTOP_START_LOCK,
  flushDesktopOnHide,
  openDesktopStore,
  SESSION_CHECK_INTERVAL_MS,
  startDesktop,
  watchSessionChecks,
} from '../desktop/start.js';
import {
  configureCaptchaOrigin,
  stageCanaryDualShell,
} from '../scripts/stage-canary-dual-shell.mjs';
import {
  DESKTOP_THEME_INIT_HASH,
  DESKTOP_THEME_INIT_SCRIPT,
  verifyZeroThirdPartyJs,
} from '../scripts/verify-zero-third-party-js.mjs';
import {
  createIdbWorkspaceStorage,
  formatIdbName,
  openWorkspaceIdb,
} from '../src/idb-storage.js';
import { createBroadcastBus, createMemoryIdbFactory } from './memory-idb.mjs';

globalThis.BroadcastChannel = createBroadcastBus();

const desktopHtml = new URL('../desktop/index.html', import.meta.url);
const desktopBoot = new URL('../desktop/boot.js', import.meta.url);

void test('the desktop CSP permits the boot module, Wasm, the preview wheel bridge, the inline theme init script, blob workers, and blob media', async () => {
  const html = await readFile(desktopHtml, 'utf8');
  assert.match(
    html,
    /script-src 'self' 'wasm-unsafe-eval' 'sha256-[\w+/]{43}=' 'sha256-[\w+/]{43}=';/
  );
  assert.ok(html.includes(DESKTOP_THEME_INIT_HASH));
  assert.match(html, /worker-src 'self' blob:;/);
  // The audio client plays attachments from Blob URLs.
  assert.match(html, /media-src 'self' blob:;/);
  assert.match(
    configureCaptchaOrigin(html, 'https://captcha.example.org'),
    /media-src 'self' blob:;/
  );
  assert.deepEqual(
    [...html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/g)].map(
      ([, attributes, body]) => [attributes.trim(), body.trim()]
    ),
    [
      ['', DESKTOP_THEME_INIT_SCRIPT.trim()],
      ['id="affine-desktop-manifest" type="application/json"', '{}'],
      ['type="module" src="/desktop/boot.js"', ''],
    ]
  );
});

void test('both desktop URLs load the same boot module and imports', async () => {
  const html = await readFile(desktopHtml, 'utf8');
  const bootTag = html.match(/<script type="module" src="([^"]+)"><\/script>/);
  assert.ok(bootTag);
  const boot = await readFile(desktopBoot, 'utf8');
  const imports = [...boot.matchAll(/(?:from |import\()'([^']+)'/g)].map(
    match => match[1]
  );
  for (const path of ['/desktop', '/desktop/']) {
    const bootUrl = new URL(bootTag[1], 'https://example.org' + path);
    assert.equal(bootUrl.pathname, '/desktop/boot.js');
    assert.deepEqual(
      imports.map(specifier => new URL(specifier, bootUrl).pathname),
      [
        '/preview-workers.js',
        '/src/auth-host.js',
        '/src/boot-progress.js',
        '/desktop/start.js',
        '/pkg/affine_desktop.js',
        '/pkg/affine_desktop_webgl.js',
      ]
    );
  }
});

void test('desktop index.html preloads the exact static ESM module closure of boot.js', async () => {
  const html = await readFile(desktopHtml, 'utf8');
  const preloads = [];
  for (const [tag] of html.matchAll(/<link\b[^>]*>/gi)) {
    if (!/\brel\s*=\s*["']modulepreload["']/i.test(tag)) continue;
    const hrefMatch = tag.match(/\bhref\s*=\s*["']([^"']+)["']/i);
    assert.ok(hrefMatch, `modulepreload link is missing href: ${tag}`);
    preloads.push(hrefMatch[1]);
  }

  assert.equal(
    preloads.length,
    new Set(preloads).size,
    'modulepreload links must not contain duplicates'
  );
  for (const href of preloads) {
    assert.ok(
      href.startsWith('/'),
      `modulepreload href must be root-relative: ${href}`
    );
    assert.notEqual(
      href,
      '/desktop/boot.js',
      'modulepreload must not list /desktop/boot.js because release staging hashes it'
    );
  }

  const resolveModuleUrl = pathname =>
    pathname === '/preview-workers.js'
      ? new URL(
          '../../../../../blocksuite/crates/playground/web/preview-workers.js',
          import.meta.url
        )
      : new URL('..' + pathname, import.meta.url);

  const staticImportRe =
    /(?:^|[;\n])\s*(?:import\s+(?:[^'";]*?\s+from\s+)?|export\s+[^'";]*?\s+from\s+)['"]([^'"]+)['"]/g;
  const visited = new Set(['/desktop/boot.js']);
  const queue = ['/desktop/boot.js'];
  while (queue.length > 0) {
    const current = queue.shift();
    const fileUrl = resolveModuleUrl(current);
    assert.ok(existsSync(fileUrl), `missing static module file for ${current}`);
    const source = (await readFile(fileUrl, 'utf8'))
      .replace(/\/\*[\s\S]*?\*\//g, '')
      .replace(/^\s*\/\/.*$/gm, '');
    for (const match of source.matchAll(staticImportRe)) {
      const next = new URL(match[1], 'https://example.org' + current).pathname;
      if (!visited.has(next)) {
        visited.add(next);
        queue.push(next);
      }
    }
  }
  visited.delete('/desktop/boot.js');

  assert.deepEqual([...preloads].sort(), [...visited].sort());
  for (const href of preloads) {
    assert.ok(
      existsSync(resolveModuleUrl(href)),
      `missing physical file for modulepreload href ${href}`
    );
  }
});

void test('the static gate rejects Desktop inline scripts, extra CSP sources, and third-party boot imports', async t => {
  const webRoot = await mkdtemp(join(tmpdir(), 'affine-desktop-csp-'));
  t.after(() => rm(webRoot, { recursive: true, force: true }));
  await mkdir(join(webRoot, 'desktop'));
  const html = await readFile(desktopHtml, 'utf8');
  const wrongHash = html
    .match(/'sha256-([\w+/]{43}=)'/)[1]
    .replace(/^./, char => (char === 'A' ? 'B' : 'A'));
  await writeFile(
    join(webRoot, 'desktop/index.html'),
    html
      .replace("script-src 'self'", "script-src 'self' 'unsafe-inline' blob:")
      .replace(/'sha256-[\w+/]{43}='/, `'sha256-${wrongHash}'`)
      .replace('</body>', '<script type="module">start()</script></body>')
  );
  await writeFile(join(webRoot, 'desktop/boot.js'), "import 'third-party';\n");
  const { violations } = verifyZeroThirdPartyJs({
    webRoot,
    hostsRoot: webRoot,
  });
  assert.ok(
    violations.some(v => v.includes('desktop/index.html: inline executable'))
  );
  for (const token of ["'unsafe-inline'", 'blob:', `'sha256-${wrongHash}'`]) {
    assert.ok(
      violations.some(v =>
        v.includes(
          `desktop/index.html: forbidden CSP script-src token "${token}"`
        )
      )
    );
  }
  assert.ok(
    violations.some(v =>
      v.includes('desktop/index.html: CSP script-src must include')
    )
  );
  assert.ok(
    violations.some(v =>
      v.includes(
        'desktop/boot.js: bare or external static import "third-party"'
      )
    )
  );
});

void test('desktop boot loads the configured fonts and workers before mount', async t => {
  const boot = await readFile(desktopBoot, 'utf8');
  const desktopStart = JSON.stringify(
    new URL('../desktop/start.js', import.meta.url).href
  );
  const serif = '/assets/fonts/SourceSerif4-VariableFont_opsz,wght.ttf';
  const serifItalic =
    '/assets/fonts/SourceSerif4-Italic-VariableFont_opsz,wght.ttf';
  const fallbackFonts = [
    'Inter-VariableFont_slnt,wght.ttf',
    'IBMPlexMono-Regular.ttf',
    'IBMPlexMono-Bold.ttf',
    'IBMPlexMono-Italic.ttf',
    'IBMPlexMono-BoldItalic.ttf',
    'NotoSansArabic-Regular.ttf',
    'NotoSansHebrew-Regular.ttf',
  ]
    .map(name => '/assets/fonts/' + name)
    .concat(serif, serifItalic);
  const baseFonts = {
    latin: '/latin',
    mono: '/mono',
    monoBold: '/mono-bold',
    monoItalic: '/mono-italic',
    monoBoldItalic: '/mono-bold-italic',
    arabic: '/arabic',
    hebrew: '/hebrew',
  };
  const baseUrls = Object.values(baseFonts);
  const legacyFonts = baseUrls.map(url => '/legacy' + url);
  const manifestSerif = '/fonts/serif-hash.ttf';
  const manifestSerifItalic = '/fonts/serif-italic-hash.ttf';
  const workers = {
    math: { script: '/math.js', wasm: '/math.wasm' },
    mermaid: { script: '/mermaid.js', wasm: '/mermaid.wasm' },
    pdf: { script: '/pdf.js', wasm: '/pdf.wasm' },
    typst: { script: '/typst.js', wasm: '/typst.wasm' },
  };
  const legacyWorkers = { mathScript: '/legacy-math.js' };
  const cases = [
    {
      name: 'release manifest with both serif fonts',
      manifest: {
        fonts: {
          ...baseFonts,
          serif: manifestSerif,
          serifItalic: manifestSerifItalic,
        },
        workers,
      },
      legacyFonts,
      legacyWorkers,
      expectedFonts: [...baseUrls, manifestSerif, manifestSerifItalic],
      expectedWorkers: {
        mathScript: '/math.js',
        mathWasm: '/math.wasm',
        mermaidScript: '/mermaid.js',
        mermaidWasm: '/mermaid.wasm',
        pdfScript: '/pdf.js',
        pdfWasm: '/pdf.wasm',
        typstScript: '/typst.js',
        typstWasm: '/typst.wasm',
      },
    },
    {
      name: 'release manifest with one serif font',
      manifest: { fonts: { ...baseFonts, serif: manifestSerif } },
      expectedFonts: [...baseUrls, manifestSerif],
    },
    {
      name: 'older release manifest without serif assets',
      manifest: { fonts: baseFonts },
      expectedFonts: baseUrls,
    },
    { name: 'empty manifest', manifest: {}, expectedFonts: fallbackFonts },
    { name: 'missing manifest', expectedFonts: fallbackFonts },
    {
      name: 'empty manifest with legacy fonts',
      manifest: {},
      legacyFonts,
      expectedFonts: legacyFonts,
    },
    {
      name: 'incomplete fonts and empty workers use legacy overrides',
      manifest: { fonts: { latin: '/partial-latin' }, workers: {} },
      legacyFonts,
      legacyWorkers,
      expectedFonts: legacyFonts,
      expectedWorkers: legacyWorkers,
    },
    {
      name: 'incomplete manifest with a declared serif font and legacy fonts',
      manifest: { fonts: { serifItalic: manifestSerifItalic } },
      legacyFonts,
      expectedFonts: [...legacyFonts, manifestSerifItalic],
    },
    {
      name: 'missing required mono font',
      manifest: { fonts: baseFonts },
      expectedFonts: baseUrls,
      missingFont: baseFonts.mono,
    },
  ];
  const moduleUrl = source =>
    'data:text/javascript,' + encodeURIComponent(source);
  for (const entry of cases) {
    await t.test(entry.name, async t => {
      const requestedFonts = [];
      t.mock.method(globalThis, 'fetch', async url => {
        requestedFonts.push(url);
        const index = entry.expectedFonts.indexOf(url);
        return index === -1 || url === entry.missingFont
          ? new Response(null, { status: 404 })
          : new Response(Uint8Array.of(index));
      });
      const errors = t.mock.method(console, 'error', () => {});
      const fixtures = moduleUrl(`
        // ${entry.name}
        import { startDesktop as mountDesktop } from ${desktopStart};
        export { desktopFontUrls } from ${desktopStart};
        export const calls = [];
        export const window = Object.assign(new EventTarget(), {
          location: { pathname: '/desktop/' },
          navigator: { gpu: { requestAdapter: async () => ${entry.missingFont ? 'null' : '{}'} } },
          __AFFINE_FONT_ASSETS__: ${JSON.stringify(entry.legacyFonts)},
          __AFFINE_WORKER_ASSETS__: ${JSON.stringify(entry.legacyWorkers)},
          __playgroundPreview: {
            registerFont: bytes => calls.push(['preview-font', ...bytes]),
          },
        });
        export const document = {
          querySelectorAll: () => [],
          getElementById: id => id === 'affine-desktop-manifest'
            ? ${JSON.stringify(entry.manifest && { textContent: JSON.stringify(entry.manifest) }) ?? 'null'}
            : null,
          createElement: () => ({ setAttribute() {} }),
          body: { append: notice => calls.push(['alert', notice.textContent]) },
        };
        export const location = { origin: 'https://example.org', search: '?doc=a' };
        export const matchMedia = () => ({ matches: true });
        export function installPlaygroundPreviewBridge(wasm, base) {
          calls.push(['preview', wasm.name, base, window.__AFFINE_WORKER_ASSETS__]);
        }
        export function startDesktop(wasm, fonts, query, dark, preview) {
          calls.push(['start', wasm.name, fonts, query, dark, preview]);
          return mountDesktop(wasm, fonts, query, dark, preview, async () => 'store', null, {});
        }
        export default function init() {}
        export const register_web_desktop_font = bytes => calls.push(['font', ...bytes]);
        export const web_desktop_workspace_ids = () => [];
        export const wasm_desktop_main = () => {
          calls.push(['mount']);
          queueMicrotask(() => window.dispatchEvent(new Event('ui:graphics-ready')));
        };
        export function flushDesktopOnHide(wasm, store, target) {
          calls.push(['flush', wasm.name, store, target === window]);
        }
        export const name = 'desktop-wasm';
      `);
      const source =
        `import { window, document, location, matchMedia } from ${JSON.stringify(fixtures)};\n` +
        boot
          .replace(
            "'../src/auth-host.js'",
            JSON.stringify(new URL('../src/auth-host.js', import.meta.url).href)
          )
          .replace(
            "'../src/boot-progress.js'",
            JSON.stringify(
              new URL('../src/boot-progress.js', import.meta.url).href
            )
          )
          .replace("'../preview-workers.js'", JSON.stringify(fixtures))
          .replace("'./start.js'", JSON.stringify(fixtures))
          .replace("'/pkg/affine_desktop.js'", JSON.stringify(fixtures))
          .replace("'/pkg/affine_desktop_webgl.js'", JSON.stringify(fixtures));
      await import(moduleUrl(source));
      const { calls, window } = await import(fixtures);
      assert.deepEqual(calls, [
        [
          'preview',
          'desktop-wasm',
          'https://example.org/',
          entry.expectedWorkers,
        ],
        [
          'start',
          'desktop-wasm',
          entry.expectedFonts,
          '?doc=a',
          true,
          window.__playgroundPreview,
        ],
        ...(entry.missingFont
          ? [
              [
                'alert',
                `AFFiNE Desktop could not start: Font ${entry.missingFont} returned HTTP 404`,
              ],
            ]
          : [
              ...entry.expectedFonts.flatMap((_, index) => [
                ['font', index],
                ['preview-font', index],
              ]),
              ['mount'],
              ['flush', 'desktop-wasm', 'store', true],
            ]),
      ]);
      assert.deepEqual(requestedFonts, entry.expectedFonts);
      assert.equal(errors.mock.callCount(), entry.missingFont ? 1 : 0);
    });
  }
});

void test('Desktop boot selects a backend and retries after a failed WebGPU start', async t => {
  const moduleUrl = source =>
    'data:text/javascript,' + encodeURIComponent(source);
  const boot = await readFile(desktopBoot, 'utf8');
  const cases = [
    { name: 'usable adapter', adapter: true, expected: ['webgpu'] },
    { name: 'no adapter', adapter: false, expected: ['webgl'] },
    {
      name: 'asynchronous graphics failure',
      adapter: true,
      failure: 'event',
      expected: ['webgpu', 'webgl'],
    },
    {
      name: 'synchronous mount failure',
      adapter: true,
      failure: 'throw',
      expected: ['webgpu', 'webgl'],
    },
    {
      name: 'forced WebGL',
      adapter: true,
      query: '?webgl=1',
      expected: ['webgl'],
    },
    {
      name: 'WebGL locked for the tab',
      adapter: true,
      locked: true,
      expected: ['webgl'],
    },
  ];

  for (const entry of cases) {
    await t.test(entry.name, async t => {
      const warn = t.mock.method(console, 'warn', () => {});
      const fixtures = moduleUrl(`
        // ${entry.name}
        export const calls = [];
        export const location = { origin: 'https://example.org', search: ${JSON.stringify(entry.query ?? '')} };
        let staleCanvas = false;
        export const document = {
          getElementById: () => null,
          querySelectorAll: () => staleCanvas ? [canvas] : [],
        };
        const canvas = { remove() { staleCanvas = false; calls.push('remove canvas'); } };
        export const window = Object.assign(new EventTarget(), {
          navigator: {
            gpu: { async requestAdapter(...args) {
              calls.push(['probe', args]);
              return ${entry.adapter} ? {} : null;
            } },
          },
          sessionStorage: {
            getItem: key => ${entry.locked === true} && key === 'affine:desktop:force-webgl' ? '1' : null,
            setItem: (key, value) => calls.push(['lock', key, value]),
          },
        });
        export const matchMedia = () => ({ matches: false });
        export const prepareWebAuth = () => true;
        export const desktopFontUrls = () => [];
        export const installPlaygroundPreviewBridge = () => {};
        export async function startDesktop(wasm) {
          calls.push(['start', wasm.name]);
          await wasm.wasm_desktop_main();
          return 'store';
        }
        export function flushDesktopOnHide(wasm, store) {
          calls.push(['flush', wasm.name, store]);
        }
        export function mount(name) {
          const failure = name === 'webgpu' && ${JSON.stringify(entry.failure ?? '')};
          staleCanvas = Boolean(failure);
          if (failure === 'throw') throw new Error('Mount failed');
          queueMicrotask(() => window.dispatchEvent(
            new Event(failure ? 'ui:graphics-failed' : 'ui:graphics-ready')
          ));
        }
      `);
      const moduleFor = name =>
        moduleUrl(`
        import { mount } from ${JSON.stringify(fixtures)};
        export const name = ${JSON.stringify(name)};
        export function wasm_desktop_main() { mount(name); }
      `);
      const source =
        `import { window, document, location, matchMedia } from ${JSON.stringify(fixtures)};\n` +
        boot
          .replace("'../src/auth-host.js'", JSON.stringify(fixtures))
          .replace(
            "'../src/boot-progress.js'",
            JSON.stringify(
              new URL('../src/boot-progress.js', import.meta.url).href
            )
          )
          .replace("'../preview-workers.js'", JSON.stringify(fixtures))
          .replace("'./start.js'", JSON.stringify(fixtures))
          .replace(
            "'/pkg/affine_desktop.js'",
            JSON.stringify(moduleFor('webgpu'))
          )
          .replace(
            "'/pkg/affine_desktop_webgl.js'",
            JSON.stringify(moduleFor('webgl'))
          );
      await import(moduleUrl(source));
      const { calls } = await import(fixtures);
      assert.deepEqual(calls, [
        ...(!entry.query && !entry.locked ? [['probe', []]] : []),
        ...entry.expected.flatMap(name =>
          name === 'webgpu' && entry.failure
            ? [
                ['start', name],
                'remove canvas',
                ['lock', 'affine:desktop:force-webgl', '1'],
              ]
            : [
                ['start', name],
                ['flush', name, 'store'],
              ]
        ),
      ]);
      assert.equal(warn.mock.callCount(), entry.failure ? 1 : 0);
    });
  }
});

void test('the desktop registers fonts in order, then, under the start lock, opens its store, mounts the selected theme, panes, and document, and waits until the seeded workspaces are written', async t => {
  for (const [query, prefersDark, preference, split, workspace, doc] of [
    ['', false, 'system', false, undefined, undefined],
    ['', true, 'system', false, undefined, undefined],
    ['?theme=light&split=1', true, 'light', true, undefined, undefined],
    ['?theme=dark&split=true', false, 'dark', true, undefined, undefined],
    [
      '?theme=system&split=false&workspace=ws-b&doc=doc-arch',
      true,
      'system',
      false,
      'ws-b',
      'doc-arch',
    ],
  ]) {
    await t.test(query + ' system dark=' + prefersDark, async t => {
      const requests = [];
      const calls = [];
      const store = {
        docIds: () => [],
        get seeded() {
          calls.push('seeded');
          return Promise.resolve();
        },
      };
      const locks = {
        request: async (name, task) => {
          calls.push(['lock', name]);
          const result = await task();
          calls.push('unlock');
          return result;
        },
      };
      t.mock.method(Date, 'now', () => 42);
      t.mock.method(globalThis, 'fetch', async url => {
        requests.push(url);
        return new Response(Uint8Array.of(url.endsWith('latin') ? 1 : 2));
      });
      const wasm = {
        default: async () => calls.push('init'),
        register_web_desktop_font: bytes => calls.push(['font', ...bytes]),
        web_desktop_workspace_ids: () => ['ws-a', 'ws-b'],
        wasm_desktop_main: (...args) => {
          const host = args.pop();
          assert.equal(typeof host.onSplitClosed, 'function');
          assert.equal(host.themePreference, preference);
          calls.push(['mount', ...args]);
        },
      };
      const preview = {
        registerFont: bytes => calls.push(['preview', ...bytes]),
      };
      const opened = await startDesktop(
        wasm,
        ['/latin', '/mono'],
        query,
        prefersDark,
        preview,
        async ids => {
          calls.push(['store', ...ids]);
          return store;
        },
        locks
      );
      assert.equal(opened, store);
      assert.deepEqual(requests, ['/latin', '/mono']);
      assert.deepEqual(calls, [
        'init',
        ['font', 1],
        ['preview', 1],
        ['font', 2],
        ['preview', 2],
        ['lock', DESKTOP_START_LOCK],
        ['store', 'ws-a', 'ws-b'],
        ['mount', prefersDark, split, workspace, doc, store, 42],
        'seeded',
        'unlock',
      ]);
    });
  }
});

void test('a public Desktop URL mounts before workspace storage with a lazy transport even when offline', async () => {
  const href =
    'https://example.com/workspace/team/doc?workspace=private&split=1';
  for (const onLine of [true, false]) {
    const mounts = [];
    const env = {
      location: new URL(href),
      navigator: { onLine },
      fetch: () => assert.fail('startup must not fetch cloud data'),
    };
    const store = await startDesktop(
      {
        default: async () => {},
        is_web_desktop_public_url(url, origin) {
          assert.equal(url, href);
          assert.equal(origin, env.location.origin);
          return true;
        },
        mount_web_desktop_host: (...args) => mounts.push(args),
        web_desktop_workspace_ids: () => assert.fail('private workspace IDs'),
      },
      [],
      env.location.search,
      false,
      {},
      () => assert.fail('private workspace store'),
      { request: () => assert.fail('private workspace lock') },
      env
    );
    assert.equal(store, null);
    assert.equal(mounts.length, 1);
    const [dark, split, workspace, doc, storage, , , transport, url, origin] =
      mounts[0];
    assert.deepEqual(
      [dark, split, workspace, doc, storage],
      [false, false, undefined, undefined, undefined]
    );
    assert.equal(typeof transport?.request, 'function');
    assert.equal(url, href);
    assert.equal(origin, env.location.origin);
  }
});

void test('an offline workspace mounts with a transport and makes no cloud requests', async () => {
  const location = new URL('https://example.com/desktop/');
  const store = {};
  const actual = await startDesktop(
    {
      default: async () => {},
      web_desktop_workspace_ids: () => [],
      is_web_desktop_public_url: () => false,
      mount_web_desktop_host: (...args) => {
        assert.equal(args[4], store);
        assert.equal(typeof args[7]?.request, 'function');
        assert.equal(args[8], undefined);
      },
    },
    [],
    '',
    false,
    {},
    async () => store,
    { request: (_name, run) => run() },
    {
      location,
      navigator: { onLine: false },
      fetch: () => assert.fail('private startup sent a cloud request'),
    }
  );
  assert.equal(actual, store);
});

void test('the public Back callback returns to a same-origin entry or opens the persistent desktop', async () => {
  const origin = 'https://example.com';
  const share = `${origin}/workspace/team/doc`;
  const desktop = `${origin}/desktop/`;
  for (const { previous, referrer, expected } of [
    { previous: desktop, expected: 'back' },
    { referrer: desktop, expected: 'back' },
    { previous: share, referrer: desktop, expected: desktop },
    { previous: `${origin}/workspace/team/other`, expected: desktop },
    { referrer: 'https://other.example/desktop/', expected: desktop },
    { expected: desktop },
  ]) {
    const actions = [];
    const location = Object.assign(new URL(share), {
      replace: href => actions.push(href),
    });
    const env = {
      location,
      document: { referrer },
      history: {
        length: previous || referrer ? 2 : 1,
        back: () => actions.push('back'),
      },
      navigation: previous
        ? {
            currentEntry: { index: 1 },
            entries: () => [{ url: previous }, { url: share }],
          }
        : undefined,
    };
    await startDesktop(
      {
        default: async () => {},
        is_web_desktop_public_url: href =>
          new URL(href).pathname.startsWith('/workspace/'),
        mount_web_desktop_host: (...args) => args[10](),
      },
      [],
      '',
      false,
      {},
      () => assert.fail('public startup opened workspace storage'),
      undefined,
      env
    );
    assert.deepEqual(actions, [expected]);
  }
});

void test('a desktop URL passes its decoded target, mode and ordered selection IDs to Wasm', async () => {
  for (const [query, initialDocMode, blockIds, elementIds = []] of [
    ['', undefined, []],
    ['&mode=page&blockIds=first%2Csecond', 'page', ['first', 'second']],
    [
      '&blockIds=first,,&blockIds=second%2Cfirst&blockIds=',
      undefined,
      ['first', 'second'],
    ],
    [
      '&mode=edgeless&blockIds=note&elementIds=shape%2Cframe&elementIds=shape,,arrow',
      'edgeless',
      ['note'],
      ['shape', 'frame', 'arrow'],
    ],
    ['&mode=foo', undefined, []],
  ]) {
    const wasm = {
      default() {},
      web_desktop_workspace_ids: () => [],
      wasm_desktop_main(_dark, split, workspace, doc, _store, _now, host) {
        assert.equal(split, false);
        assert.equal(workspace, 'a/b &');
        assert.equal(doc, '文?#+%');
        assert.equal(host.initialDocMode, initialDocMode);
        assert.deepEqual(host.initialBlockIds, blockIds);
        assert.deepEqual(host.initialElementIds, elementIds);
      },
    };
    await startDesktop(
      wasm,
      [],
      `?workspace=a%2Fb%20%26&doc=%E6%96%87%3F%23%2B%25${query}`,
      false,
      {},
      async () => null
    );
  }
});

void test('desktop restores saved preferences after a cold mount and forwards live system changes', async () => {
  const media = new EventTarget();
  media.matches = false;
  const stored = new Map();
  const changes = [];
  const env = {
    localStorage: {
      getItem: key => stored.get(key) ?? null,
      setItem: (key, value) => stored.set(key, value),
    },
    matchMedia(query) {
      assert.equal(query, '(prefers-color-scheme: dark)');
      return media;
    },
  };
  const mount = async search => {
    let mounted;
    const wasm = {
      default() {},
      web_desktop_workspace_ids: () => [],
      wasm_desktop_main(
        systemDark,
        _split,
        _workspace,
        _doc,
        _store,
        _now,
        host
      ) {
        mounted = { host, systemDark };
      },
    };
    await startDesktop(
      wasm,
      [],
      search,
      false,
      {},
      async () => null,
      null,
      env
    );
    return mounted;
  };

  const first = await mount('');
  assert.equal(first.host.defaultDocMode, 'page');
  assert.equal(first.host.themePreference, 'system');
  assert.equal(first.systemDark, false);
  first.host.savePreferences(undefined, 'light');
  first.host.savePreferences('edgeless');

  media.matches = true;
  const second = await mount('?theme=dark');
  assert.equal(second.host.defaultDocMode, 'edgeless');
  assert.equal(second.host.themePreference, 'light');
  assert.equal(second.systemDark, true);
  second.host.watchSystemTheme(dark => changes.push(dark));
  for (const matches of [false, true]) {
    const event = new Event('change');
    event.matches = matches;
    media.dispatchEvent(event);
  }
  assert.deepEqual(changes, [false, true]);
});

void test('closing the final split removes only split from the desktop URL', () => {
  const state = { scroll: 24 };
  const env = {
    location: {
      href: 'https://example.com/desktop/?workspace=ws&doc=page&theme=dark&mode=edgeless&split=1&split=true#block',
    },
    history: {
      state,
      replaceState(received, title, url) {
        assert.equal(received, state);
        assert.equal(title, '');
        env.location.href = url.href;
        this.calls++;
      },
      calls: 0,
    },
  };
  clearDesktopSplit(env);
  clearDesktopSplit(env);
  assert.equal(env.history.calls, 1);
  assert.equal(
    env.location.href,
    'https://example.com/desktop/?workspace=ws&doc=page&theme=dark&mode=edgeless#block'
  );
});

void test('the desktop writes queued changes when its page is hidden or unloaded', () => {
  const calls = [];
  const win = new EventTarget();
  win.document = new EventTarget();
  win.document.visibilityState = 'visible';
  flushDesktopOnHide(
    { flush_web_desktop: () => calls.push('wasm') },
    { flush: async () => calls.push('store') },
    win
  );
  win.document.dispatchEvent(new Event('visibilitychange'));
  assert.deepEqual(calls, []);
  win.document.visibilityState = 'hidden';
  win.document.dispatchEvent(new Event('visibilitychange'));
  win.dispatchEvent(new Event('pagehide'));
  win.dispatchEvent(new Event('beforeunload'));
  assert.deepEqual(calls, ['wasm', 'store', 'wasm', 'store', 'wasm', 'store']);
});

async function openTestStore(indexedDB) {
  return { store: await openDesktopStore(['ws'], { indexedDB }) };
}

async function storedFrames(indexedDB, docId) {
  const { store } = await openTestStore(indexedDB);
  return store.docFrames('ws', docId).map(bin => [...bin]);
}

void test('the desktop store deletes a blob in call order with the blob writes of the same key', async () => {
  const indexedDB = createMemoryIdbFactory();
  const { store: seed } = await openTestStore(indexedDB);
  seed.pushUpdate('ws', 'page', Uint8Array.of(1));
  for (const key of ['stored', 'kept', 'again', 'sent']) {
    seed.putBlob('ws', key, Uint8Array.of(1));
  }
  await seed.flush();

  const { store } = await openTestStore(indexedDB);
  assert.deepEqual(store.blobIds('ws').sort(), [
    'again',
    'kept',
    'sent',
    'stored',
  ]);
  // A queued write that a delete replaces never commits.
  store.putBlob('ws', 'queued', Uint8Array.of(3));
  store.deleteBlob('ws', 'queued');
  // A read before the write sees the delete at once.
  store.deleteBlob('ws', 'stored');
  assert.equal(await store.loadBlob('ws', 'stored'), null);
  // A write after the delete keeps its new bytes.
  store.deleteBlob('ws', 'again');
  store.putBlob('ws', 'again', Uint8Array.of(4));
  assert.deepEqual(await store.loadBlob('ws', 'again'), Uint8Array.of(4));
  assert.deepEqual(store.blobIds('ws').sort(), ['kept', 'sent']);
  await store.flush();
  // A write that already started commits before the delete that follows it.
  store.putBlob('ws', 'sent', Uint8Array.of(5));
  const started = store.flush();
  store.deleteBlob('ws', 'sent');
  store.putBlob('ws', 'sent', Uint8Array.of(6));
  await started;
  await store.flush();

  const { store: cold } = await openTestStore(indexedDB);
  assert.deepEqual(cold.blobIds('ws').sort(), ['again', 'kept', 'sent']);
  assert.deepEqual(cold.blobBytes('ws', 'again'), Uint8Array.of(4));
  assert.deepEqual(cold.blobBytes('ws', 'sent'), Uint8Array.of(6));
  assert.equal(await cold.loadBlob('ws', 'stored'), null);
  assert.equal(await cold.loadBlob('ws', 'queued'), null);
});

void test('desktop startup releases all initial frames after mount or mount failure and keeps writing', async t => {
  for (const fails of [false, true]) {
    await t.test(fails ? 'mount fails' : 'mount succeeds', async () => {
      const indexedDB = createMemoryIdbFactory();
      const { store: seed } = await openTestStore(indexedDB);
      seed.pushUpdate('ws', 'page', Uint8Array.of(1));
      seed.pushUpdate('ws', 'other', Uint8Array.of(2));
      await seed.flush();

      const failure = new Error('mount failed');
      let store;
      const wasm = {
        default() {},
        web_desktop_workspace_ids: () => ['ws'],
        wasm_desktop_main(_dark, _split, _workspace, _doc, mountedStore) {
          store = mountedStore;
          assert.deepEqual(store.docIds('ws').sort(), ['other', 'page']);
          assert.deepEqual(store.docFrames('ws', 'page'), [Uint8Array.of(1)]);
          if (fails) throw failure;
        },
      };
      const startup = startDesktop(wasm, [], '', false, {}, ids =>
        openDesktopStore(ids, { indexedDB })
      );
      if (fails) await assert.rejects(startup, failure);
      else assert.equal(await startup, store);
      assert.deepEqual(store.docIds('ws'), []);
      assert.deepEqual(store.docFrames('ws', 'page'), []);
      assert.deepEqual(store.docFrames('ws', 'other'), []);

      store.pushUpdate('ws', 'page', Uint8Array.of(3));
      store.deleteDoc('ws', 'other');
      await store.flush();
      const { store: reopened } = await openTestStore(indexedDB);
      assert.deepEqual(reopened.docIds('ws'), ['page']);
      assert.deepEqual(reopened.docFrames('ws', 'page'), [
        Uint8Array.of(1),
        Uint8Array.of(3),
      ]);
    });
  }
});

void test('the desktop store applies the updates and deletions of a document in call order', async () => {
  for (const [name, steps, frames] of [
    [
      'update, flush, delete, update',
      ['put 10', 'flush', 'delete', 'put 20'],
      [[20]],
    ],
    ['update, update, delete', ['put 10', 'put 20', 'delete'], []],
    ['update, flush, delete', ['put 10', 'flush', 'delete'], []],
    [
      'delete, update',
      ['put 10', 'flush', 'delete', 'flush', 'put 30'],
      [[30]],
    ],
  ]) {
    const idb = createMemoryIdbFactory();
    const { store } = await openTestStore(idb);
    for (const step of steps) {
      const [op, byte] = step.split(' ');
      if (op === 'put') store.pushUpdate('ws', 'page', Uint8Array.of(+byte));
      else if (op === 'delete') store.deleteDoc('ws', 'page');
      else await store.flush();
    }
    await store.flush();
    assert.deepEqual(await storedFrames(idb, 'page'), frames, name);
  }
});

void test('a second flush resolves after the writes that an earlier flush started', async () => {
  const idb = createMemoryIdbFactory();
  const { store } = await openTestStore(idb);
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  let firstDone = false;
  const first = store.flush().then(() => {
    firstDone = true;
  });
  await store.flush();
  assert.equal(firstDone, true);
  assert.deepEqual(await storedFrames(idb, 'page'), [[1]]);
  await first;
});

void test('desktop flush waits for a batch queued while the media and document transaction before it commits', async t => {
  const indexedDB = createMemoryIdbFactory();
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'ws' },
    { indexedDB }
  );
  t.after(() => db.close());
  const transaction = db.transaction.bind(db);
  const commits = [Promise.withResolvers(), Promise.withResolvers()];
  const scopes = [];
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode === 'readwrite') {
      const gate = commits[scopes.length];
      scopes.push(stores.includes('blobData'));
      const commit = tx.commit.bind(tx);
      tx.commit = () => gate.resolve(commit);
    }
    return tx;
  });
  const store = await openDesktopStore(['ws'], {
    indexedDB: {
      open() {
        const req = { result: db };
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  });
  store.putBlob('ws', 'media', Uint8Array.of(9));
  store.pushUpdate('ws', 'a', Uint8Array.of(1));
  const commitA = await commits[0].promise;
  store.pushUpdate('ws', 'b', Uint8Array.of(2));
  let done = false;
  const flushed = store.flush().then(() => {
    done = true;
  });
  commitA();
  const commitB = await commits[1].promise;
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(done, false);
  commitB();
  await flushed;
  assert.deepEqual(scopes, [true, false]);

  const { store: cold } = await openTestStore(indexedDB);
  assert.deepEqual(cold.docFrames('ws', 'a'), [Uint8Array.of(1)]);
  assert.deepEqual(cold.docFrames('ws', 'b'), [Uint8Array.of(2)]);
  assert.deepEqual(cold.blobBytes('ws', 'media'), Uint8Array.of(9));
});

void test('the desktop store flush resolves after a failed transaction is written again in call order', async t => {
  const errors = [];
  t.mock.method(console, 'error', (...args) => errors.push(args[0]));
  t.mock.method(Date, 'now', () => 1_000);
  const diskFull = async (idb, store) => {
    store.pushUpdate('ws', 'page', Uint8Array.of(2));
    idb.failNextWriteTransaction(new Error('disk full'));
  };
  for (const [name, fail, later, page] of [
    ['the transaction failed', diskFull, [], [[2]]],
    ['the transaction failed before a deletion', diskFull, ['delete'], []],
    [
      'the transaction failed before a deletion and an update',
      diskFull,
      ['delete', 'put 3'],
      [[3]],
    ],
  ]) {
    errors.length = 0;
    const idb = createMemoryIdbFactory();
    const { store } = await openTestStore(idb);
    await fail(idb, store);
    const failed = store.flush();
    store.pushUpdate('ws', 'other', Uint8Array.of(7));
    for (const step of later) {
      if (step === 'delete') store.deleteDoc('ws', 'page');
      else store.pushUpdate('ws', 'page', Uint8Array.of(+step.split(' ')[1]));
    }
    await store.flush();
    await failed;
    assert.deepEqual((await storedFrames(idb, 'page')).sort(), page, name);
    assert.deepEqual(await storedFrames(idb, 'other'), [[7]], name);
    assert.equal(errors.length, 1, name);
  }
});

for (const recovery of ['transient', 'flush', 'pagehide', 'new write']) {
  void test(`the first desktop write failure releases the start lock before recovery by ${recovery}`, async t => {
    const idb = globalThis.indexedDB ?? createMemoryIdbFactory();
    const workspace = `ws-start-${recovery}`;
    const quota = new DOMException('Storage is full', 'QuotaExceededError');
    const transient = recovery === 'transient';
    const releaseRead = Promise.withResolvers();
    const retryRead = Promise.withResolvers();
    const warnings = t.mock.method(console, 'warn', () => {});
    const errors = t.mock.method(console, 'error', () => {});
    let writes = 0;
    let locked = false;
    let firstFlush;
    const locks = {
      async request(name, mount) {
        assert.equal(name, DESKTOP_START_LOCK);
        locked = true;
        try {
          return await mount();
        } finally {
          locked = false;
        }
      },
    };
    const wasm = {
      default() {},
      web_desktop_workspace_ids: () => [workspace],
      wasm_desktop_main(_dark, _split, _workspace, _doc, store) {
        store.pushUpdate(workspace, 'root', Uint8Array.of(1));
        firstFlush = store.flush();
      },
    };
    const db = await openWorkspaceIdb(
      { flavour: 'local', type: 'workspace', id: workspace },
      { indexedDB: idb }
    );
    t.after(() => db.close());
    const transaction = db.transaction.bind(db);
    t.mock.method(db, 'transaction', (stores, mode) => {
      if (mode === 'readwrite' && ++writes === 1 && transient) {
        throw new DOMException('Write failed', 'AbortError');
      }
      const tx = transaction(stores, mode);
      if (mode === 'readwrite' && writes === 1) {
        tx.commit = () => {
          Object.defineProperty(tx, 'error', { value: quota, writable: true });
          tx.abort(quota);
        };
      }
      if (mode === 'readonly' && writes === 1 && transient) {
        Object.defineProperty(tx, 'oncomplete', {
          set(complete) {
            Object.defineProperty(tx, 'oncomplete', {
              value: async event => {
                retryRead.resolve();
                await releaseRead.promise;
                complete(event);
              },
            });
          },
        });
      }
      return tx;
    });
    const openStore = ids =>
      openDesktopStore(ids, {
        indexedDB: {
          open() {
            const req = { result: db };
            queueMicrotask(() => req.onsuccess());
            return req;
          },
        },
      });
    const store = await startDesktop(wasm, [], '', false, {}, openStore, locks);
    assert.equal(locked, false);
    assert.equal(writes, 1);
    if (transient) {
      await retryRead.promise;
      releaseRead.resolve();
      await firstFlush;
      assert.equal(errors.mock.callCount(), 1);
    } else {
      await assert.rejects(firstFlush, quota);
      assert.equal(warnings.mock.callCount(), 1);
      assert.equal(errors.mock.callCount(), 0);
      if (recovery === 'pagehide') {
        const win = new EventTarget();
        win.document = new EventTarget();
        flushDesktopOnHide({ flush_web_desktop() {} }, store, win);
        win.dispatchEvent(new Event('pagehide'));
        assert.equal(
          writes,
          2,
          'pagehide starts the transaction synchronously'
        );
      } else if (recovery === 'new write') {
        store.pushUpdate(workspace, 'root', Uint8Array.of(2));
      }
      await store.flush();
    }
    assert.equal(writes, 2);
    const cold = await openDesktopStore([workspace], { indexedDB: idb });
    assert.deepEqual(
      cold.docFrames(workspace, 'root').map(bin => [...bin]),
      recovery === 'new write' ? [[1], [2]] : [[1]]
    );
  });
}

void test('the desktop store is seeded once a write to each workspace that it held no document of commits', async () => {
  const idb = createMemoryIdbFactory();
  const state = async store => {
    let done = false;
    void store.seeded.then(() => {
      done = true;
    });
    await new Promise(resolve => setImmediate(resolve));
    return done;
  };
  const empty = await openDesktopStore(['ws', 'other'], { indexedDB: idb });
  assert.equal(await state(empty), false, 'nothing written');
  empty.pushUpdate('ws', 'page', Uint8Array.of(1));
  await empty.flush();
  assert.equal(await state(empty), false, 'one of two workspaces written');
  empty.pushUpdate('other', 'page', Uint8Array.of(2));
  await empty.flush();
  assert.equal(await state(empty), true, 'both workspaces written');

  const stored = await openDesktopStore(['ws', 'other'], { indexedDB: idb });
  assert.equal(await state(stored), true, 'the store holds both workspaces');

  const failed = await openDesktopStore(['new'], { indexedDB: idb });
  failed.reportError('the stored documents do not decode');
  assert.equal(await state(failed), true, 'the desktop runs in memory only');
});

const mediaPng = Uint8Array.from(
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAcnRFWHRDb21tZW50AHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHh4eHibF5f4AAAADUlEQVR4nGOQnHbnPwAE4gKL26X5MQAAAABJRU5ErkJggg==',
    'base64'
  )
);

const turn = () => new Promise(resolve => setImmediate(resolve));

/** Opens `ids` with the database of `quotaId` limited to `limit()` bytes of media and frames per transaction. */
async function openQuotaLimitedDesktop(t, indexedDB, ids, quotaId, limit) {
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: quotaId },
    { indexedDB }
  );
  t.after(() => db.close());
  const transaction = db.transaction.bind(db);
  const quota = new DOMException('Storage is full', 'QuotaExceededError');
  /** Store scope of each `readwrite` transaction of `quotaId`. */
  const writes = [];
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode !== 'readwrite') return tx;
    writes.push([...stores].sort().join(','));
    let bytes = 0;
    const objectStore = tx.objectStore.bind(tx);
    tx.objectStore = name => {
      const store = objectStore(name);
      for (const method of ['add', 'put']) {
        const write = store[method].bind(store);
        store[method] = record => {
          bytes += (record.data ?? record.bin)?.byteLength ?? 0;
          return write(record);
        };
      }
      return store;
    };
    const commit = tx.commit.bind(tx);
    tx.commit = () => {
      if (bytes <= limit()) return commit();
      Object.defineProperty(tx, 'error', { value: quota, writable: true });
      tx.abort(quota);
    };
    return tx;
  });
  const store = await openDesktopStore(ids, {
    indexedDB: {
      open(name, version) {
        if (!name.endsWith(`:${quotaId}`)) return indexedDB.open(name, version);
        const req = { result: db };
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  });
  return { store, quota, writes };
}

const MEDIA_SCOPE = 'blobData,blobs,clocks,snapshots,updates';

for (const recovery of [
  'deleteDoc',
  'deleteBlob',
  'retryBlobWrites',
  'flush',
  'pagehide',
]) {
  void test(`a quota-blocked desktop workspace keeps 16 updates and its media without new transactions, other workspaces keep saving, and ${recovery} writes all of them in one transaction`, async t => {
    const warnings = t.mock.method(console, 'warn', () => {});
    const errors = t.mock.method(console, 'error', () => {});
    const indexedDB = createMemoryIdbFactory();
    const ids = ['ws', 'ws2'];
    let limit = 1024 * 1024;
    const { store, quota, writes } = await openQuotaLimitedDesktop(
      t,
      indexedDB,
      ids,
      'ws',
      () => limit
    );
    store.pushUpdate('ws', 'old', Uint8Array.of(0));
    await store.flush();

    const image = randomFillSync(new Uint8Array(8 * 1024 * 1024));
    const icon = randomFillSync(new Uint8Array(4096));
    store.putBlob('ws', 'image', image);
    store.pushUpdate('ws', 'page', Uint8Array.of(1));
    await assert.rejects(store.flush(), quota);
    assert.deepEqual(writes, ['clocks,snapshots,updates', MEDIA_SCOPE]);

    for (let byte = 2; byte <= 17; byte++) {
      store.pushUpdate('ws', 'page', Uint8Array.of(byte));
      if (byte === 9) store.putBlob('ws', 'icon', icon);
      await turn();
    }
    store.pushUpdate('ws2', 'page', Uint8Array.of(9));
    await turn();
    assert.equal(
      writes.length,
      2,
      'the paused workspace starts no transaction'
    );
    const paused = await openDesktopStore(ids, { indexedDB });
    assert.deepEqual(paused.docFrames('ws2', 'page'), [Uint8Array.of(9)]);
    assert.deepEqual(paused.docIds('ws'), ['old']);
    assert.deepEqual(paused.blobIds('ws'), []);

    limit = Infinity;
    if (recovery === 'deleteDoc') {
      store.deleteDoc('ws', 'old');
      for (let tick = 0; tick < 4; tick++) await turn();
    } else if (recovery === 'deleteBlob') {
      store.deleteBlob('ws', 'image');
      for (let tick = 0; tick < 4; tick++) await turn();
    } else if (recovery === 'retryBlobWrites') {
      store.retryBlobWrites();
      for (let tick = 0; tick < 4; tick++) await turn();
    } else if (recovery === 'flush') {
      await store.flush();
    } else {
      const win = new EventTarget();
      win.document = new EventTarget();
      flushDesktopOnHide({ flush_web_desktop() {} }, store, win);
      win.dispatchEvent(new Event('pagehide'));
      assert.equal(writes.length, 3, 'pagehide starts the transaction at once');
      await store.flush();
    }
    assert.deepEqual(writes.slice(2), [MEDIA_SCOPE]);
    assert.equal(warnings.mock.callCount(), 1);
    assert.equal(errors.mock.callCount(), 0);

    const cold = await openDesktopStore(ids, { indexedDB });
    assert.deepEqual(
      cold.docFrames('ws', 'page'),
      Array.from({ length: 17 }, (_, i) => Uint8Array.of(i + 1))
    );
    assert.deepEqual(
      cold.docIds('ws').sort(),
      recovery === 'deleteDoc' ? ['page'] : ['old', 'page']
    );
    assert.deepEqual(
      cold.blobBytes('ws', 'image'),
      recovery === 'deleteBlob' ? undefined : image
    );
    assert.deepEqual(cold.blobBytes('ws', 'icon'), icon);
    assert.deepEqual(cold.docFrames('ws2', 'page'), [Uint8Array.of(9)]);
  });
}

void test('a quota-blocked desktop workspace keeps only the newest bytes of a replaced image, so a flush under the same 1 MiB quota writes the image and all 9 updates', async t => {
  t.mock.method(console, 'warn', () => {});
  const indexedDB = createMemoryIdbFactory();
  const { store, quota, writes } = await openQuotaLimitedDesktop(
    t,
    indexedDB,
    ['ws'],
    'ws',
    () => 1024 * 1024
  );
  store.putBlob('ws', 'k', new Uint8Array(8 * 1024 * 1024));
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  await assert.rejects(store.flush(), quota);
  for (let byte = 2; byte <= 9; byte++) {
    store.putBlob(
      'ws',
      'k',
      byte === 9 ? Uint8Array.of(7) : new Uint8Array(1024 * 1024)
    );
    store.pushUpdate('ws', 'page', Uint8Array.of(byte));
    await turn();
  }
  assert.equal(writes.length, 1);
  await store.flush();
  assert.deepEqual(writes, [MEDIA_SCOPE, MEDIA_SCOPE]);

  const cold = await openDesktopStore(['ws'], { indexedDB });
  assert.deepEqual(cold.blobBytes('ws', 'k'), Uint8Array.of(7));
  assert.deepEqual(
    cold.docFrames('ws', 'page'),
    Array.from({ length: 9 }, (_, i) => Uint8Array.of(i + 1))
  );
});

const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});

/** A valid RGB PNG of random pixels, which no codec can make smaller. */
function incompressiblePng(side) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, 'latin1'), data]);
    let crc = 0xffffffff;
    for (const byte of body) crc = crcTable[(crc ^ byte) & 0xff] ^ (crc >>> 8);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE((crc ^ 0xffffffff) >>> 0, body.length + 4);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(side, 0);
  header.writeUInt32BE(side, 4);
  header.set([8, 2, 0, 0, 0], 8);
  const rows = randomFillSync(Buffer.alloc(side * (side * 3 + 1)));
  for (let y = 0; y < side; y++) rows[y * (side * 3 + 1)] = 0;
  return new Uint8Array(
    Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk('IHDR', header),
      chunk('IDAT', deflateSync(rows)),
      chunk('IEND', Buffer.alloc(0)),
    ])
  );
}

for (const outcome of ['commits', 'exceeds the quota']) {
  void test(`six documents with incompressible PNG media restore all or none of their media and frames when their one transaction ${outcome}`, async t => {
    t.mock.method(console, 'warn', () => {});
    const indexedDB = createMemoryIdbFactory();
    const full = outcome !== 'commits';
    const { store, quota, writes } = await openQuotaLimitedDesktop(
      t,
      indexedDB,
      ['ws'],
      'ws',
      () => (full ? 0 : Infinity)
    );
    const docs = Array.from({ length: 6 }, (_, i) => ({
      docId: `page-${i}`,
      blobId: `image-${i}`,
      png: incompressiblePng(203),
    }));
    for (const { docId, blobId, png } of docs) {
      assert.ok(png.byteLength >= 123_218, `${png.byteLength} bytes`);
      assert.ok(deflateSync(png).byteLength >= png.byteLength);
      store.putBlob('ws', blobId, png);
      store.pushUpdate('ws', docId, Uint8Array.of(1));
    }
    if (full) await assert.rejects(store.flush(), quota);
    else await store.flush();
    assert.deepEqual(writes, [MEDIA_SCOPE]);

    const cold = await openDesktopStore(['ws'], { indexedDB });
    const restored = docs.filter(
      ({ docId, blobId, png }) =>
        cold.docFrames('ws', docId).length === 1 &&
        Buffer.from(png).equals(cold.blobBytes('ws', blobId) ?? Buffer.alloc(0))
    );
    t.diagnostic(
      `Restored ${restored.length}/6 documents with ${docs[0].png.byteLength} B PNG media`
    );
    assert.equal(restored.length, full ? 0 : 6);
    assert.equal(cold.blobIds('ws').length, full ? 0 : 6);
  });
}

void test('a cold desktop store reads the media of each workspace with documents in one transaction, skips the media of an empty workspace, and releases it', async t => {
  const indexedDB = createMemoryIdbFactory();
  const ids = ['full', 'empty'];
  const seed = await openDesktopStore(ids, { indexedDB });
  seed.putBlob('full', 'a', Uint8Array.of(1));
  seed.putBlob('full', 'b', Uint8Array.of(2));
  seed.pushUpdate('full', 'page', Uint8Array.of(3));
  seed.putBlob('empty', 'orphan', Uint8Array.of(4));
  seed.pushUpdate('empty', 'page', Uint8Array.of(5));
  seed.deleteDoc('empty', 'page');
  await seed.flush();

  const reads = new Map();
  const dbs = new Map();
  for (const id of ids) {
    const db = await openWorkspaceIdb(
      { flavour: 'local', type: 'workspace', id },
      { indexedDB }
    );
    t.after(() => db.close());
    const transaction = db.transaction.bind(db);
    reads.set(id, 0);
    t.mock.method(db, 'transaction', (stores, mode) => {
      if ([stores].flat().includes('blobs')) reads.set(id, reads.get(id) + 1);
      return transaction(stores, mode);
    });
    dbs.set(`local:workspace:${id}`, db);
  }
  const cold = await openDesktopStore(ids, {
    indexedDB: {
      open(name) {
        const req = { result: dbs.get(name) };
        assert.ok(req.result, name);
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  });
  assert.deepEqual(Object.fromEntries(reads), { full: 1, empty: 0 });
  assert.deepEqual(cold.blobIds('full'), ['a', 'b']);
  assert.deepEqual(cold.blobBytes('full', 'b'), Uint8Array.of(2));
  assert.deepEqual(cold.blobIds('empty'), []);

  cold.releaseInitialFrames();
  assert.deepEqual(cold.blobIds('full'), []);
  assert.equal(cold.blobBytes('full', 'a'), undefined);
  assert.deepEqual(cold.docIds('full'), []);
});

void test('desktop commits each workspace blob with its document in one transaction and restores the latest bytes at cold mount', async t => {
  const indexedDB = createMemoryIdbFactory();
  const ids = ['ws-a', 'ws-b', 'ws-empty'];
  const openStore = workspaceIds =>
    openDesktopStore(workspaceIds, { indexedDB });
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'ws-a' },
    { indexedDB }
  );
  const errors = t.mock.method(console, 'error', () => {});
  const warnings = t.mock.method(console, 'warn', () => {});
  const transaction = db.transaction.bind(db);
  const failure = new DOMException('Storage is full', 'QuotaExceededError');
  const env = {
    indexedDB: {
      open(name, version) {
        if (!name.endsWith(':ws-a')) return indexedDB.open(name, version);
        const req = { result: db };
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  };
  let fail = true;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (fail && mode === 'readwrite' && stores.includes('blobData')) {
      fail = false;
      tx.commit = () => tx.abort(failure);
    }
    return tx;
  });
  const store = await openDesktopStore(ids, env);
  const source = 'same-source';
  const otherBytes = Uint8Array.of(7, 8);
  assert.equal(mediaPng.length, 196);

  store.putBlob('ws-a', source, mediaPng);
  store.pushUpdate('ws-a', 'page', Uint8Array.of(1));
  store.putBlob('ws-b', source, otherBytes);
  store.pushUpdate('ws-b', 'page', Uint8Array.of(2));
  await assert.rejects(store.flush(), failure);
  const beforeRetry = await openStore(ids);
  assert.deepEqual(beforeRetry.blobIds('ws-a'), []);
  assert.deepEqual(beforeRetry.docIds('ws-a'), []);

  const win = new EventTarget();
  win.document = new EventTarget();
  flushDesktopOnHide({ flush_web_desktop() {} }, store, win);
  win.dispatchEvent(new Event('pagehide'));
  await store.flush();
  assert.equal(errors.mock.callCount(), 0);
  assert.equal(warnings.mock.callCount(), 1);

  for (const [id, bytes] of [
    ['ws-a', mediaPng],
    ['ws-b', otherBytes],
  ]) {
    const storage = createIdbWorkspaceStorage({
      flavour: 'local',
      type: 'workspace',
      id,
      indexedDB,
    });
    try {
      assert.deepEqual((await storage.getBlob(source))?.data, bytes);
    } finally {
      storage.close();
    }
  }

  const changed = mediaPng.slice(0, 12);
  store.putBlob('ws-a', source, changed);
  const writing = store.flush();
  store.putBlob('ws-a', source, mediaPng);
  await writing;

  let mountedStore;
  const wasm = {
    default() {},
    web_desktop_workspace_ids: () => ids,
    wasm_desktop_main(_dark, _split, workspace, doc, cold) {
      mountedStore = cold;
      assert.equal(workspace, 'ws-a');
      assert.equal(doc, 'page');
      assert.deepEqual(cold.docFrames('ws-a', 'page'), [Uint8Array.of(1)]);
      assert.deepEqual(cold.blobIds('ws-a'), [source]);
      assert.deepEqual(cold.blobBytes('ws-a', source), mediaPng);
      assert.deepEqual(cold.blobBytes('ws-b', source), otherBytes);
      assert.deepEqual(cold.blobIds('ws-empty'), []);
      cold.pushUpdate('ws-empty', 'root', Uint8Array.of(3));
    },
  };
  assert.equal(
    await startDesktop(
      wasm,
      [],
      '?workspace=ws-a&doc=page',
      false,
      {},
      openStore
    ),
    mountedStore
  );
  assert.deepEqual(mountedStore.blobIds('ws-a'), []);
});

void test('a failed IDB blob request leaves no committed data and can be retried', async () => {
  const indexedDB = createMemoryIdbFactory();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws',
    indexedDB,
  });
  const failure = new Error('blob request failed');
  const blob = { key: 'image', mime: 'image/png', data: mediaPng };
  try {
    await storage.open();
    indexedDB.failNextWriteTransaction(failure);
    await assert.rejects(storage.setBlob(blob), failure);
    assert.equal(await storage.getBlob(blob.key), null);
    await storage.setBlob(blob);
    assert.deepEqual((await storage.getBlob(blob.key))?.data, mediaPng);
  } finally {
    storage.close();
  }
});

void test('desktop keeps cold URL targets only for the matching route selected by Wasm', async () => {
  const indexedDB = createMemoryIdbFactory();
  const initial = await openDesktopStore(['ws'], { indexedDB });
  initial.pushUpdate('ws', 'trashed-page', Uint8Array.of(1));
  await initial.flush();

  for (const doc of ['trashed-page', 'visible-page', undefined]) {
    const location = {
      href: 'https://example.com/desktop/?theme=dark&workspace=ws&doc=trashed-page&mode=page&blockIds=first%2Csecond&blockIds=third&elementIds=shape',
    };
    const history = {
      state: { keep: true },
      replaceState(state, _title, url) {
        assert.equal(state, this.state);
        location.href = url.href;
      },
    };
    const wasm = {
      default() {},
      web_desktop_workspace_ids: () => ['ws'],
      wasm_desktop_main(_dark, _split, workspace, requested, cold) {
        assert.equal(requested, 'trashed-page');
        assert.deepEqual(cold.docFrames(workspace, requested), [
          Uint8Array.of(1),
        ]);
        cold.setRoute(workspace, doc);
      },
    };
    await startDesktop(
      wasm,
      [],
      new URL(location.href).search,
      false,
      {},
      ids => openDesktopStore(ids, { indexedDB, location, history })
    );
    assert.equal(new URL(location.href).searchParams.get('theme'), 'dark');
    const params = new URL(location.href).searchParams;
    assert.equal(params.get('doc'), doc ?? null);
    assert.equal(params.get('mode'), doc === 'trashed-page' ? 'page' : null);
    assert.deepEqual(
      params.getAll('blockIds'),
      doc === 'trashed-page' ? ['first,second', 'third'] : []
    );
    assert.equal(
      params.get('elementIds'),
      doc === 'trashed-page' ? 'shape' : null
    );
  }
});

void test('desktop group URLs round-trip with one target and drop document selections', async () => {
  const indexedDB = createMemoryIdbFactory();
  const ids = ['ws'];
  const initial = await openDesktopStore(ids, { indexedDB });
  initial.pushUpdate('ws', 'page', Uint8Array.of(1));
  await initial.flush();

  for (const [key, id] of [
    ['tag', 'tag / 文'],
    ['collection', 'collection ?#&'],
  ]) {
    const location = {
      href: 'https://example.com/desktop/?workspace=ws&doc=page&mode=edgeless&blockIds=note&elementIds=shape&theme=dark',
    };
    const history = {
      replaceState(_state, _title, url) {
        location.href = url.href;
      },
    };
    const openStore = () =>
      openDesktopStore(ids, { indexedDB, location, history });
    const store = await openStore();
    const setGroup = store =>
      store.setRoute(
        'ws',
        undefined,
        key === 'tag' ? id : undefined,
        key === 'collection' ? id : undefined
      );

    setGroup(store);
    const expected = new URLSearchParams({
      workspace: 'ws',
      theme: 'dark',
      [key]: id,
    });
    assert.deepEqual([...new URL(location.href).searchParams], [...expected]);
    const wasm = {
      default() {},
      web_desktop_workspace_ids: () => ids,
      wasm_desktop_main(_dark, _split, workspace, doc, cold, _now, host) {
        assert.equal(workspace, 'ws');
        assert.equal(doc, undefined);
        assert.equal(host.initialTagId, key === 'tag' ? id : undefined);
        assert.equal(
          host.initialCollectionId,
          key === 'collection' ? id : undefined
        );
        assert.equal(host.initialDocMode, undefined);
        assert.deepEqual(host.initialBlockIds, []);
        assert.deepEqual(host.initialElementIds, []);
        setGroup(cold);
      },
    };
    await startDesktop(
      wasm,
      [],
      new URL(location.href).search,
      false,
      {},
      openStore
    );
    assert.deepEqual([...new URL(location.href).searchParams], [...expected]);
    store.setRoute('ws', 'next-page');
    assert.deepEqual(
      [...new URL(location.href).searchParams],
      [
        ['workspace', 'ws'],
        ['theme', 'dark'],
        ['doc', 'next-page'],
      ]
    );
    store.setRoute('ws');
    assert.deepEqual(
      [...new URL(location.href).searchParams],
      [
        ['workspace', 'ws'],
        ['theme', 'dark'],
      ]
    );
  }
});

void test('openDesktopStore rejects unregistered workspaces while lazily opening registered workspaces with env', async t => {
  const indexedDB = createMemoryIdbFactory();
  const storageMap = new Map();
  const openedNames = [];
  const trackedIdb = {
    open(name, version) {
      openedNames.push(name);
      return indexedDB.open(name, version);
    },
  };
  const errors = [];
  t.mock.method(console, 'error', (_msg, err) => {
    errors.push(err?.message ?? String(_msg));
  });
  const env = {
    indexedDB: trackedIdb,
    BroadcastChannel: createBroadcastBus(),
    localStorage: {
      getItem: key => storageMap.get(key) ?? null,
      setItem: (key, value) => storageMap.set(key, value),
    },
  };
  const store = await openDesktopStore(['ws-initial'], env);

  store.pushUpdate('ws-unregistered', 'doc-1', Uint8Array.of(9));
  await store.flush();
  await store.seeded;
  assert.ok(
    errors.some(msg =>
      msg.includes('Unknown desktop workspace ws-unregistered')
    )
  );
  assert.ok(!openedNames.includes('local:workspace:ws-unregistered'));

  storageMap.set(
    'affine.desktop.workspaceRegistry',
    JSON.stringify([{ id: 'ws-registry', name: 'Registry', cloud: false }])
  );
  store.pushUpdate('ws-registry', 'root', Uint8Array.of(1, 2));
  store.registerWorkspace('ws-explicit');
  store.pushUpdate('ws-explicit', 'root', Uint8Array.of(3, 4));
  await store.flush();

  const cold = await openDesktopStore(
    ['ws-initial', 'ws-registry', 'ws-explicit'],
    { indexedDB }
  );
  assert.deepEqual(cold.docFrames('ws-registry', 'root'), [
    Uint8Array.of(1, 2),
  ]);
  assert.deepEqual(cold.docFrames('ws-explicit', 'root'), [
    Uint8Array.of(3, 4),
  ]);
});

for (const recreate of [false, true]) {
  void test(
    recreate
      ? 'desktop uses a new slot when the same workspace opens after deletion'
      : 'desktop closes a late open from a deleted workspace without writing',
    async t => {
      const beforeDelete = createMemoryIdbFactory();
      const afterDelete = createMemoryIdbFactory();
      const releaseOpen = Promise.withResolvers();
      const releaseDelete = Promise.withResolvers();
      const requests = [];
      const closed = [];
      let current = beforeDelete;
      const indexedDB = {
        open(name, version) {
          requests.push('open');
          const backend = current;
          const req = { result: null, onsuccess: null, onupgradeneeded: null };
          const issue = () => {
            const opened = backend.open(name, version);
            opened.onupgradeneeded = event => req.onupgradeneeded(event);
            opened.onsuccess = () => {
              req.result = opened.result;
              if (backend === beforeDelete) {
                t.mock.method(req.result, 'close', () => closed.push(name));
                void releaseOpen.promise.then(() => req.onsuccess());
              } else {
                req.onsuccess();
              }
            };
          };
          if (backend === beforeDelete) issue();
          else void releaseDelete.promise.then(issue);
          return req;
        },
        deleteDatabase() {
          requests.push('delete');
          current = afterDelete;
        },
      };
      const errors = t.mock.method(console, 'error', () => {});
      const store = await openDesktopStore([], { indexedDB });
      store.registerWorkspace('ws');
      store.pushUpdate('ws', 'page', Uint8Array.of(1));
      store.putBlob('ws', 'old', Uint8Array.of(2));
      const deleted = store.flush();
      store.deleteWorkspace('ws');

      if (recreate) {
        store.registerWorkspace('ws');
        store.pushUpdate('ws', 'page', Uint8Array.of(3));
        store.putBlob('ws', 'new', Uint8Array.of(4));
      } else {
        await deleted;
      }
      releaseOpen.resolve();
      await turn();
      assert.deepEqual(closed, ['local:workspace:ws']);

      // Deliver the replacement only after the old open settles and closes.
      if (recreate) store.pushUpdate('ws', 'page', Uint8Array.of(5));
      const flushed = store.flush();
      assert.deepEqual(
        requests,
        recreate ? ['open', 'delete', 'open'] : ['open', 'delete']
      );
      releaseDelete.resolve();
      await Promise.all([deleted, flushed]);
      assert.equal(errors.mock.callCount(), 0);

      const old = await openDesktopStore(['ws'], { indexedDB: beforeDelete });
      assert.deepEqual(old.docIds('ws'), []);
      assert.deepEqual(old.blobIds('ws'), []);
      if (recreate) {
        const cold = await openDesktopStore(['ws'], { indexedDB: afterDelete });
        assert.deepEqual(cold.docFrames('ws', 'page'), [
          Uint8Array.of(3),
          Uint8Array.of(5),
        ]);
        assert.deepEqual(cold.blobIds('ws'), ['new']);
        assert.deepEqual(cold.blobBytes('ws', 'new'), Uint8Array.of(4));
      }
    }
  );
}

void test('desktop saves only the new workspace after a blocked upgrade and same-ID deletion', async () => {
  const oldDatabase = createMemoryIdbFactory();
  const newDatabase = createMemoryIdbFactory();
  const name = 'local:workspace:ws';
  const v2 = oldDatabase.open(name, 2);
  const v2Connection = await new Promise(resolve => {
    v2.onsuccess = () => resolve(v2.result);
  });
  const deleted = Promise.withResolvers();
  const events = [];
  let upgrade;
  const indexedDB = {
    open(name, version) {
      if (!upgrade) {
        upgrade = {};
        return upgrade;
      }
      const request = {};
      void deleted.promise.then(() => {
        events.push('new open');
        const opened = newDatabase.open(name, version);
        opened.onupgradeneeded = request.onupgradeneeded;
        opened.onsuccess = () => {
          request.result = opened.result;
          request.onsuccess();
        };
      });
      return request;
    },
    deleteDatabase(dbName) {
      assert.equal(dbName, name);
      events.push('delete requested');
    },
  };

  const store = await openDesktopStore([], { indexedDB });
  store.registerWorkspace('ws');
  store.pushUpdate('ws', 'old-page', Uint8Array.of(1));
  const oldFlush = store.flush();
  upgrade.onblocked();
  store.deleteWorkspace('ws');
  store.registerWorkspace('ws');
  store.pushUpdate('ws', 'new-page', Uint8Array.of(2));
  const newFlush = store.flush();
  assert.deepEqual(events, ['delete requested']);

  v2Connection.close();
  const upgraded = oldDatabase.open(name, 3);
  upgraded.onupgradeneeded = upgrade.onupgradeneeded;
  await new Promise(resolve => {
    upgraded.onsuccess = () => {
      events.push('old open succeeds');
      upgrade.result = upgraded.result;
      upgrade.result.close = () => {
        events.push('delete completes');
        deleted.resolve();
      };
      upgrade.onsuccess();
      resolve();
    };
  });
  assert.deepEqual(events.slice(0, 3), [
    'delete requested',
    'old open succeeds',
    'delete completes',
  ]);
  await Promise.all([oldFlush, newFlush]);
  assert.equal(events.at(-1), 'new open');
  const cold = await openDesktopStore(['ws'], { indexedDB });
  assert.deepEqual(cold.docIds('ws'), ['new-page']);
  assert.deepEqual(cold.docFrames('ws', 'new-page'), [Uint8Array.of(2)]);
});

void test('desktop cancels writes to a deleted open workspace while preserving writes and errors in other workspaces', async t => {
  const indexedDB = createMemoryIdbFactory();
  const errors = t.mock.method(console, 'error', () => {});
  t.mock.method(console, 'warn', () => {});
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'deleted' },
    { indexedDB }
  );
  const closed = t.mock.method(db, 'close');
  const transaction = db.transaction.bind(db);
  let commit;
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode === 'readwrite') {
      commit = tx.commit.bind(tx);
      tx.commit = () => {};
    }
    return tx;
  });
  const store = await openDesktopStore(['deleted', 'kept'], {
    indexedDB: {
      open(name, version) {
        if (!name.endsWith(':deleted')) return indexedDB.open(name, version);
        const req = { result: db };
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  });
  store.pushUpdate('deleted', 'in-flight', Uint8Array.of(1));
  store.pushUpdate('kept', 'page', Uint8Array.of(2));
  const flushed = store.flush();
  assert.equal(typeof commit, 'function');
  store.pushUpdate('deleted', 'queued', Uint8Array.of(3));
  store.deleteWorkspace('deleted');
  assert.equal(closed.mock.callCount(), 1);
  await flushed;
  assert.equal(errors.mock.callCount(), 0);
  commit();

  const cold = await openDesktopStore(['kept'], { indexedDB });
  assert.deepEqual(cold.docFrames('kept', 'page'), [Uint8Array.of(2)]);

  const failure = new DOMException('Storage is full', 'QuotaExceededError');
  indexedDB.failNextWriteTransaction(failure);
  store.pushUpdate('kept', 'page', Uint8Array.of(4));
  await assert.rejects(store.flush(), error => error === failure);
});

void test('desktop propagates an open error for a current workspace and can reopen it', async t => {
  const indexedDB = createMemoryIdbFactory();
  const failure = new Error('Cannot open workspace');
  const errors = t.mock.method(console, 'error', () => {});
  let first = true;
  const store = await openDesktopStore([], {
    indexedDB: {
      open(name, version) {
        if (!first) return indexedDB.open(name, version);
        first = false;
        const req = { error: failure };
        queueMicrotask(() => req.onerror());
        return req;
      },
    },
  });
  store.registerWorkspace('ws');
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  await assert.rejects(store.flush(), error => error === failure);
  assert.equal(errors.mock.callCount(), 1);

  store.pushUpdate('ws', 'page', Uint8Array.of(2));
  await store.flush();
  const cold = await openDesktopStore(['ws'], { indexedDB });
  assert.deepEqual(cold.docFrames('ws', 'page'), [Uint8Array.of(2)]);
});

void test('desktop releases the start lock when the last workspace awaiting a seed is deleted', async () => {
  const indexedDB = createMemoryIdbFactory();
  const mounted = Promise.withResolvers();
  let released = false;
  const started = startDesktop(
    {
      default: async () => {},
      web_desktop_workspace_ids: () => ['kept', 'deleted'],
      wasm_desktop_main: (_dark, _split, _workspace, _doc, store) =>
        mounted.resolve(store),
    },
    [],
    '',
    false,
    {},
    openDesktopStore,
    {
      async request(name, mount) {
        assert.equal(name, DESKTOP_START_LOCK);
        const store = await mount();
        released = true;
        return store;
      },
    },
    { indexedDB }
  );
  const store = await mounted.promise;
  store.pushUpdate('kept', 'page', Uint8Array.of(1));
  await store.flush();
  assert.equal(released, false);

  store.deleteWorkspace('deleted');
  await turn();
  assert.equal(released, true);
  assert.equal(await started, store);
});

/**
 * Adds a key cursor to the `updatedAt` index of `snapshots` of the in-memory
 * IndexedDB double, which has none. The cursor walks the index keys in
 * order. It reads the records with the `getAll` that the double had before
 * other test wrappers, so read counters do not see it.
 */
function withSnapshotTimeCursor(factory) {
  const patched = new WeakSet();
  const patchDb = db => {
    if (patched.has(db)) return;
    patched.add(db);
    const transaction = db.transaction.bind(db);
    db.transaction = (names, mode) => {
      const tx = transaction(names, mode);
      const objectStore = tx.objectStore.bind(tx);
      tx.objectStore = storeName => {
        const store = objectStore(storeName);
        if (storeName !== 'snapshots') return store;
        const getAll = store.getAll.bind(store);
        const index = store.index.bind(store);
        store.index = indexName => {
          const found = index(indexName);
          if (indexName !== 'updatedAt') return found;
          return {
            ...found,
            openKeyCursor() {
              const req = { result: null, onsuccess: null, onerror: null };
              const all = getAll();
              all.onsuccess = () => {
                const entries = all.result
                  .map(value => ({
                    key: value.updatedAt,
                    primaryKey: value.docId,
                  }))
                  .sort(
                    (a, b) =>
                      +a.key - +b.key || (a.primaryKey < b.primaryKey ? -1 : 1)
                  );
                for (const entry of entries) {
                  req.result = { ...entry, continue() {} };
                  req.onsuccess?.();
                }
                req.result = null;
                req.onsuccess?.();
              };
              return req;
            },
          };
        };
        return store;
      };
      return tx;
    };
  };
  return {
    ...factory,
    open(name, version) {
      const req = factory.open(name, version);
      return new Proxy(req, {
        get(target, prop) {
          const value = Reflect.get(target, prop);
          if (prop === 'result' && value) patchDb(value);
          return value;
        },
      });
    },
  };
}

/**
 * Opens the store of workspace `id` and records each request that reads
 * stored values, by store name and key. Key cursors are not recorded.
 */
async function recordDesktopValueReads(t, indexedDB, id) {
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id },
    { indexedDB }
  );
  t.after(() => db.close());
  const reads = [];
  const transaction = db.transaction.bind(db);
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    const objectStore = tx.objectStore.bind(tx);
    tx.objectStore = name => {
      const store = objectStore(name);
      for (const method of ['get', 'getAll']) {
        const read = store[method].bind(store);
        store[method] = key => {
          reads.push({ store: name, method, key });
          return read(key);
        };
      }
      return store;
    };
    return tx;
  });
  return {
    reads,
    indexedDB: {
      open(name, version) {
        if (name !== `local:workspace:${id}`) {
          return indexedDB.open(name, version);
        }
        const req = { result: db };
        queueMicrotask(() => req.onsuccess());
        return req;
      },
    },
  };
}

/**
 * Wraps an IndexedDB factory so that a read-only transaction runs its
 * requests only after every `readwrite` transaction created before it
 * completes, as browsers order transactions with overlapping scopes. The
 * in-memory double runs read-only requests at once.
 */
function orderTransactions(indexedDB) {
  let writes = Promise.resolve();
  const wrapDb = db =>
    new Proxy(db, {
      get(target, prop) {
        if (prop !== 'transaction') return Reflect.get(target, prop);
        return (names, mode) => {
          if (mode === 'readwrite') {
            const tx = target.transaction(names, mode);
            let settle;
            writes = Promise.all([writes, new Promise(r => (settle = r))]);
            return new Proxy(tx, {
              set(txTarget, key, value) {
                if (key === 'oncomplete' || key === 'onabort') {
                  txTarget[key] = event => {
                    settle();
                    value?.(event);
                  };
                  return true;
                }
                return Reflect.set(txTarget, key, value);
              },
            });
          }
          /** @type {IDBTransaction | null} */
          let real = null;
          const queued = [];
          const proxyTx = {
            error: null,
            oncomplete: null,
            onabort: null,
            commit() {},
            objectStore: name => {
              const request = (call, args) => {
                const req = {
                  result: undefined,
                  error: null,
                  onsuccess: null,
                  onerror: null,
                };
                const run = () => {
                  const store = real.objectStore(name);
                  const r = call(store)(...args);
                  r.onsuccess = event => {
                    req.result = r.result;
                    req.onsuccess?.(event);
                  };
                  r.onerror = event => {
                    req.error = r.error;
                    req.onerror?.(event);
                  };
                };
                if (real) run();
                else queued.push(run);
                return req;
              };
              return {
                get: (...args) => request(store => store.get.bind(store), args),
                getAll: (...args) =>
                  request(store => store.getAll.bind(store), args),
                openKeyCursor: (...args) =>
                  request(store => store.openKeyCursor.bind(store), args),
                index: indexName => ({
                  getAll: (...args) =>
                    request(store => {
                      const index = store.index(indexName);
                      return index.getAll.bind(index);
                    }, args),
                  openKeyCursor: (...args) =>
                    request(store => {
                      const index = store.index(indexName);
                      return index.openKeyCursor.bind(index);
                    }, args),
                }),
              };
            },
          };
          void writes.then(() => {
            real = target.transaction(names, mode);
            real.oncomplete = event => proxyTx.oncomplete?.(event);
            real.onabort = event => {
              proxyTx.error = real.error;
              proxyTx.onabort?.(event);
            };
            for (const run of queued.splice(0)) run();
          });
          return proxyTx;
        };
      },
    });
  return {
    open(name, version) {
      const req = indexedDB.open(name, version);
      return new Proxy(req, {
        get(target, prop) {
          const value = Reflect.get(target, prop);
          return prop === 'result' && value ? wrapDb(value) : value;
        },
      });
    },
  };
}

void test('a lazy desktop store of a 1,000-page workspace with 50 blobs reads only the first-screen documents at startup and loads pages, media, and IDs on demand with uncommitted changes', async t => {
  const memory = withSnapshotTimeCursor(createMemoryIdbFactory());
  const seed = await openDesktopStore(['ws'], { indexedDB: memory });
  for (const docId of [
    'ws',
    'db$docProperties',
    'userdata$alice$ws$favorite',
  ]) {
    seed.pushUpdate('ws', docId, Uint8Array.of(1));
  }
  for (let i = 0; i < 1000; i += 1) {
    seed.pushUpdate('ws', `page-${i}`, Uint8Array.of(10, i & 0xff));
  }
  for (let i = 0; i < 50; i += 1) {
    const bytes = new Uint8Array(256 * 1024);
    bytes[0] = i;
    seed.putBlob('ws', `blob-${i}`, bytes);
  }
  await seed.flush();

  const { reads, indexedDB } = await recordDesktopValueReads(t, memory, 'ws');
  const store = await openDesktopStore(['ws'], {
    indexedDB: orderTransactions(indexedDB),
    lazyTier1: true,
    initialDocIdsByWorkspace: { ws: ['page-3'] },
  });
  const firstScreen = [
    'db$docProperties',
    'page-3',
    'userdata$alice$ws$favorite',
    'ws',
  ];
  assert.deepEqual(store.docIds('ws').sort(), firstScreen);
  assert.deepEqual(store.docFrames('ws', 'page-3'), [Uint8Array.of(10, 3)]);
  assert.deepEqual(store.blobIds('ws'), []);
  const docOf = read => (read.store === 'updates' ? read.key[0] : read.key);
  const frameReads = reads.filter(
    read => read.store === 'updates' || read.store === 'snapshots'
  );
  assert.deepEqual(
    frameReads.filter(read => !firstScreen.includes(docOf(read))),
    []
  );
  assert.deepEqual(
    reads.filter(
      read =>
        read.store === 'blobData' ||
        (read.method === 'getAll' && read.store !== 'clocks')
    ),
    []
  );
  console.log(
    `lazy desktop cold start of 1,003 documents and 50 blobs: ${frameReads.length} frame reads, 0 reads of other pages, 0 blob reads`
  );

  assert.deepEqual(await store.loadDocFrames('ws', 'page-900'), [
    Uint8Array.of(10, 900 & 0xff),
  ]);
  assert.equal((await store.loadBlob('ws', 'blob-7'))[0], 7);
  assert.equal(await store.loadBlob('ws', 'missing'), null);
  assert.equal(await store.loadBlob('other', 'blob-7'), null);
  assert.deepEqual(await store.loadDocFrames('other', 'page-1'), []);
  reads.length = 0;
  assert.equal((await store.listStoredDocIds('ws')).length, 1003);
  assert.deepEqual(reads, []);

  store.pushUpdate('ws', 'page-900', Uint8Array.of(20));
  store.deleteDoc('ws', 'page-901');
  store.pushUpdate('ws', 'page-new', Uint8Array.of(21));
  store.putBlob('ws', 'blob-7', Uint8Array.of(77));
  const [page900, page901, ids, blob7] = await Promise.all([
    store.loadDocFrames('ws', 'page-900'),
    store.loadDocFrames('ws', 'page-901'),
    store.listStoredDocIds('ws'),
    store.loadBlob('ws', 'blob-7'),
  ]);
  assert.deepEqual(page900, [Uint8Array.of(10, 900 & 0xff), Uint8Array.of(20)]);
  assert.deepEqual(page901, []);
  assert.ok(ids.includes('page-new') && !ids.includes('page-901'));
  assert.equal(ids.length, 1003);
  assert.deepEqual(blob7, Uint8Array.of(77));

  await store.flush();
  assert.deepEqual(await store.loadDocFrames('ws', 'page-900'), [
    Uint8Array.of(10, 900 & 0xff),
    Uint8Array.of(20),
  ]);
  assert.deepEqual(await store.loadDocFrames('ws', 'page-new'), [
    Uint8Array.of(21),
  ]);
});

void test('the desktop store reads a change that a quota failure holds back until a later write commits it', async t => {
  t.mock.method(console, 'warn', () => {});
  t.mock.method(console, 'error', () => {});
  const indexedDB = createMemoryIdbFactory();
  let limit = 0;
  const { store, quota } = await openQuotaLimitedDesktop(
    t,
    indexedDB,
    ['ws'],
    'ws',
    () => limit
  );
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  store.putBlob('ws', 'img', Uint8Array.of(2));
  await assert.rejects(store.flush(), quota);
  assert.deepEqual(await store.loadDocFrames('ws', 'page'), [Uint8Array.of(1)]);
  assert.deepEqual(await store.loadBlob('ws', 'img'), Uint8Array.of(2));
  assert.deepEqual(await store.listStoredDocIds('ws'), ['page']);

  limit = Infinity;
  await store.flush();
  assert.deepEqual(await store.loadDocFrames('ws', 'page'), [Uint8Array.of(1)]);
  const cold = await openDesktopStore(['ws'], { indexedDB });
  assert.deepEqual(cold.docFrames('ws', 'page'), [Uint8Array.of(1)]);
  assert.deepEqual(await cold.loadBlob('ws', 'img'), Uint8Array.of(2));
});

void test('reads of a deleted workspace return empty results even after the same ID is registered again', async () => {
  let memory = createMemoryIdbFactory();
  const indexedDB = {
    open: (...args) => memory.open(...args),
    deleteDatabase: () => {
      memory = createMemoryIdbFactory();
    },
  };
  const store = await openDesktopStore(['ws'], { indexedDB });
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  store.putBlob('ws', 'img', Uint8Array.of(2));
  await store.flush();
  const reads = [
    store.loadDocFrames('ws', 'page'),
    store.loadBlob('ws', 'img'),
    store.listStoredDocIds('ws'),
  ];
  await Promise.resolve();
  store.deleteWorkspace('ws');
  store.registerWorkspace('ws');
  store.pushUpdate('ws', 'page', Uint8Array.of(3));
  store.putBlob('ws', 'img', Uint8Array.of(4));
  await store.flush();

  assert.deepEqual(await Promise.all(reads), [[], null, []]);
  assert.deepEqual(await store.loadDocFrames('ws', 'page'), [Uint8Array.of(3)]);
  assert.deepEqual(await store.loadBlob('ws', 'img'), Uint8Array.of(4));
  assert.deepEqual(await store.listStoredDocIds('ws'), ['page']);
});

void test('a flush writes every distinct blob and the last same-task replacement', async () => {
  const indexedDB = createMemoryIdbFactory();
  const store = await openDesktopStore(['ws'], { indexedDB });
  for (let index = 0; index < 4096; index++) {
    store.putBlob('ws', String(index), Uint8Array.of(index & 0xff));
  }
  store.putBlob('ws', '0', Uint8Array.of(255));
  await store.flush();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws',
    indexedDB,
  });
  const blobs = await storage.getAllBlobsRaw();
  storage.close();
  assert.equal(blobs.size, 4096);
  for (let index = 0; index < 4096; index++) {
    assert.deepEqual(
      blobs.get(String(index)),
      Uint8Array.of(index ? index & 0xff : 255)
    );
  }
});

void test('a deletion that commits before a read does not erase the frames that another connection writes after it', async () => {
  const memory = createMemoryIdbFactory();
  const indexedDB = orderTransactions(memory);
  const store = await openDesktopStore(['ws'], { indexedDB });
  store.pushUpdate('ws', 'page', Uint8Array.of(1));
  await store.flush();
  const other = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws',
    indexedDB,
    now: () => Date.UTC(2030, 0, 1),
  });
  await other.open();

  store.deleteDoc('ws', 'page');
  // Start the deletion transaction, then the read, then the remote write.
  await Promise.resolve();
  await Promise.resolve();
  const read = store.loadDocFrames('ws', 'page');
  const remote = other.writeDocOpsNow([
    { docId: 'page', bin: Uint8Array.of(9) },
  ]);
  assert.deepEqual(await read, [Uint8Array.of(9)]);
  await remote;
  assert.deepEqual(await store.loadDocFrames('ws', 'page'), [Uint8Array.of(9)]);
  assert.deepEqual(await store.listStoredDocIds('ws'), ['page']);
  other.close();
});

void test('during pagehide a lazy desktop store starts at once the write of a page that it did not load and of a new page, after the stored updates', async t => {
  const indexedDB = withSnapshotTimeCursor(createMemoryIdbFactory());
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'ws-clock' },
    { indexedDB }
  );
  t.after(() => db.close());
  const seed = db.transaction(['updates', 'clocks'], 'readwrite');
  seed.objectStore('updates').put({
    docId: 'page',
    bin: Uint8Array.of(1),
    createdAt: new Date(5000),
  });
  seed.objectStore('clocks').put({ docId: 'page', timestamp: new Date(5000) });
  seed.commit();
  await new Promise(resolve => (seed.oncomplete = resolve));
  const transaction = db.transaction.bind(db);
  let writes = 0;
  t.mock.method(db, 'transaction', (stores, mode) => {
    if (mode === 'readwrite') writes += 1;
    return transaction(stores, mode);
  });

  for (const lazyTier1 of [true, false]) {
    const store = await openDesktopStore(['ws-clock'], {
      indexedDB: {
        open() {
          const req = { result: db };
          queueMicrotask(() => req.onsuccess());
          return req;
        },
      },
      lazyTier1,
      now: () => 4000,
    });
    const listeners = new Map();
    const win = {
      addEventListener: (type, listener) => listeners.set(type, listener),
      document: { addEventListener() {}, visibilityState: 'visible' },
    };
    flushDesktopOnHide({ flush_web_desktop() {} }, store, win);
    store.pushUpdate('ws-clock', 'page', Uint8Array.of(lazyTier1 ? 2 : 3));
    store.pushUpdate('ws-clock', `new-${lazyTier1}`, Uint8Array.of(4));
    const before = writes;
    listeners.get('pagehide')();
    assert.equal(writes, before + 1, `lazyTier1 ${lazyTier1}`);
    await store.flush();
  }
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-clock',
    indexedDB,
  });
  const raw = await storage.getDocRaw('page');
  assert.deepEqual(raw.updates, [
    Uint8Array.of(1),
    Uint8Array.of(2),
    Uint8Array.of(3),
  ]);
  assert.deepEqual(
    raw.updateTimes.map(time => time.getTime()),
    [5000, 5001, 5002]
  );
  assert.deepEqual(await storage.getDocTimestamps(new Date(5000)), {
    page: new Date(5002),
  });
  for (const docId of ['new-true', 'new-false']) {
    assert.deepEqual((await storage.getDocRaw(docId)).updates, [
      Uint8Array.of(4),
    ]);
  }
});

void test('a lazy desktop store writes a page that it did not load after a stored update or snapshot time that a slow clock left above the clock record', async () => {
  const indexedDB = withSnapshotTimeCursor(createMemoryIdbFactory());
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id: 'ws-skew' },
    { indexedDB }
  );
  // Another connection wrote at 9000, then one with a slow clock moved the
  // clock records back to 5001.
  const seed = db.transaction(['updates', 'snapshots', 'clocks'], 'readwrite');
  seed.objectStore('updates').put({
    docId: 'by-update',
    bin: Uint8Array.of(1),
    createdAt: new Date(9000),
  });
  seed.objectStore('snapshots').put({
    docId: 'by-snapshot',
    bin: Uint8Array.of(1),
    createdAt: new Date(9000),
    updatedAt: new Date(9000),
  });
  for (const docId of ['by-update', 'by-snapshot']) {
    seed.objectStore('updates').put({
      docId,
      bin: Uint8Array.of(2),
      createdAt: new Date(5001),
    });
    seed.objectStore('clocks').put({ docId, timestamp: new Date(5001) });
  }
  seed.commit();
  await new Promise(resolve => (seed.oncomplete = resolve));

  const store = await openDesktopStore(['ws-skew'], {
    indexedDB,
    lazyTier1: true,
    now: () => 4000,
  });
  assert.deepEqual(store.docIds('ws-skew'), []);
  store.pushUpdate('ws-skew', 'by-update', Uint8Array.of(3));
  store.pushUpdate('ws-skew', 'by-snapshot', Uint8Array.of(3));
  await store.flush();
  const storage = createIdbWorkspaceStorage({
    flavour: 'local',
    type: 'workspace',
    id: 'ws-skew',
    indexedDB,
  });
  assert.deepEqual(
    Object.keys(await storage.getDocTimestamps(new Date(9000))).sort(),
    ['by-snapshot', 'by-update']
  );
  assert.deepEqual((await storage.getDocRaw('by-update')).updates, [
    Uint8Array.of(2),
    Uint8Array.of(1),
    Uint8Array.of(3),
  ]);
});

void test('external desktop drops use protected types, read one file at a time, and cancel stale work', async () => {
  const handlers = new Map();
  const shield = [];
  const calls = [];
  const canvas = {
    clientWidth: 600,
    clientHeight: 400,
    getBoundingClientRect: () => ({
      left: 20,
      top: 10,
      width: 300,
      height: 200,
    }),
  };
  const win = {
    document: { querySelector: () => canvas },
    innerWidth: 320,
    innerHeight: 210,
    addEventListener: (name, handler) => handlers.set(name, handler),
  };
  installDesktopExternalDrop(
    {
      web_external_drop_hover: (...at) => calls.push(['hover', ...at]),
      web_external_drop_begin: (...at) => (calls.push(['begin', ...at]), 1),
      web_external_drop_cancel: () => calls.push(['cancel']),
      web_external_drop_file: (_, name) => calls.push(['file', name]),
      web_external_drop_finish: (_, urls, rejected) =>
        calls.push(['finish', urls, rejected]),
    },
    { setExternalDragShield: active => shield.push(active) },
    win
  );
  const emit = (name, dataTransfer) =>
    handlers.get(name)({
      type: name,
      clientX: 120,
      clientY: 85,
      dataTransfer,
      preventDefault() {
        calls.push(['prevent']);
      },
    });
  const protectedTransfer = {
    types: ['Files', 'text/uri-list'],
    get files() {
      throw new Error('hover read the files');
    },
    getData() {
      assert.fail('hover read the data');
    },
  };
  emit('dragenter', protectedTransfer);
  emit('dragover', protectedTransfer);
  assert.deepEqual(calls.splice(0), [
    ['prevent'],
    ['hover', 200, 150],
    ['prevent'],
    ['hover', 200, 150],
  ]);
  assert.deepEqual(shield, [true]);

  const read = [];
  const file = (name, size, arrayBuffer, type = '') => ({
    name,
    type,
    size,
    arrayBuffer() {
      read.push(name);
      return arrayBuffer();
    },
  });
  const mib = 1024 * 1024;
  let release;
  const first = new Promise(resolve => {
    release = resolve;
  });
  const drop = emit('drop', {
    types: protectedTransfer.types,
    files: [
      file('ok.png', 32 * mib, () => first),
      file('image-over.png', 32 * mib + 1, () =>
        assert.fail('large image read')
      ),
      file('empty', 0, () => assert.fail('empty file read')),
      file('bad', 1, () => Promise.reject(new Error('file read failed'))),
      file('ok.pdf', 64 * mib, () => new ArrayBuffer(1)),
      file('ok.svg', 64 * mib, () => new ArrayBuffer(1), 'image/svg+xml'),
      file('attachment-over', 64 * mib + 1, () =>
        assert.fail('large attachment read')
      ),
    ],
    getData: () =>
      '# links\r\nhttps://example.com\r\nhttps://example.com/\nfile:///tmp/local',
  });
  assert.deepEqual(read, ['ok.png']);
  assert.deepEqual(shield, [true, false]);
  release(new ArrayBuffer(1));
  await drop;
  assert.deepEqual(read, ['ok.png', 'bad', 'ok.pdf', 'ok.svg']);
  assert.deepEqual(calls.splice(0), [
    ['prevent'],
    ['cancel'],
    ['begin', 200, 150],
    ['file', 'ok.png'],
    ['file', 'ok.pdf'],
    ['file', 'ok.svg'],
    ['finish', ['https://example.com/'], 4],
    ['cancel'],
  ]);

  let late;
  const delayed = emit('drop', {
    types: ['Files'],
    files: [
      file(
        'late',
        1,
        () =>
          new Promise(resolve => {
            late = resolve;
          })
      ),
    ],
    getData: () => '',
  });
  handlers.get('keydown')({ key: 'Escape' });
  late(new ArrayBuffer(1));
  await delayed;
  assert.deepEqual(calls, [['prevent'], ['begin', 200, 150], ['cancel']]);
});

void test('Escape keeps an external drag canceled across child transitions until it ends', async () => {
  const handlers = new Map();
  const shield = [];
  let begins = 0;
  const canvas = {
    clientWidth: 320,
    clientHeight: 240,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 320, height: 240 }),
  };
  installDesktopExternalDrop(
    {
      web_external_drop_hover: () => true,
      web_external_drop_cancel: () => {},
      web_external_drop_begin: () => {
        begins++;
      },
    },
    { setExternalDragShield: active => shield.push(active) },
    {
      document: { querySelector: () => canvas },
      innerWidth: 320,
      innerHeight: 240,
      addEventListener: (name, handler) => handlers.set(name, handler),
    }
  );
  const emit = (type, data = {}) =>
    handlers.get(type)({
      type,
      clientX: 100,
      clientY: 100,
      dataTransfer: { types: ['Files'] },
      preventDefault() {},
      ...data,
    });
  for (const end of ['drop', 'dragend', 'dragleave', 'blur']) {
    shield.length = 0;
    emit('dragenter');
    emit('keydown', { key: 'Escape' });
    emit('dragenter', { relatedTarget: canvas });
    emit('dragleave', { relatedTarget: canvas });
    emit('dragover');
    assert.deepEqual(shield, [true, false]);
    await emit(end, { clientX: 0, relatedTarget: null });
    assert.equal(begins, 0);
    emit('dragenter');
    assert.deepEqual(shield, [true, false, true]);
    emit('dragend');
  }
});

void test('deleteWorkspace waits for search forgetStore to settle before deleting IndexedDB and reopening the same workspace', async t => {
  for (const outcome of ['resolve', 'reject']) {
    await t.test(outcome, async t => {
      const warnings = t.mock.method(console, 'warn', () => {});
      let memory = createMemoryIdbFactory();
      const events = [];
      const indexedDB = {
        open(name, version) {
          events.push(['open', name]);
          return memory.open(name, version);
        },
        deleteDatabase(name) {
          events.push(['delete', name]);
          memory = createMemoryIdbFactory();
        },
      };
      const pendingForget = Promise.withResolvers();
      const store = await openDesktopStore(
        ['ws'],
        { indexedDB },
        {
          forgetStore(dbName) {
            events.push(['forget', dbName]);
            return pendingForget.promise;
          },
        }
      );
      events.length = 0;

      store.deleteWorkspace('ws');
      store.registerWorkspace('ws');
      store.pushUpdate('ws', 'page', Uint8Array.of(9));
      const flushed = store.flush();
      assert.deepEqual(events, [['forget', 'local:workspace:ws']]);

      if (outcome === 'resolve') pendingForget.resolve();
      else pendingForget.reject(new Error('forget failed'));
      await flushed;

      assert.deepEqual(events, [
        ['forget', 'local:workspace:ws'],
        ['delete', 'local:workspace:ws'],
        ['open', 'local:workspace:ws'],
      ]);
      assert.equal(warnings.mock.callCount(), outcome === 'reject' ? 1 : 0);

      const reopened = await openDesktopStore(['ws'], { indexedDB });
      assert.deepEqual(reopened.docFrames('ws', 'page'), [Uint8Array.of(9)]);
    });
  }
});

void test('closeReplica and forgetStore never load the search client before a search and forward releaseStore and forgetStore after startup', async () => {
  const created = [];
  class FakeWorker {
    constructor(url, options) {
      this.url = url;
      this.options = options;
      this.messages = [];
      created.push(this);
    }
    postMessage(message) {
      this.messages.push(message);
      if (message.type === 'search') {
        queueMicrotask(() =>
          this.onmessage({ data: { type: 'hits', id: message.id, hits: [] } })
        );
      } else if (message.type === 'forget') {
        queueMicrotask(() =>
          this.onmessage({ data: { type: 'forgotten', id: message.id } })
        );
      }
    }
    terminate() {}
  }

  let locationReads = 0;
  const search = createDesktopSearch({
    Worker: FakeWorker,
    indexedDB: createMemoryIdbFactory(),
    get location() {
      locationReads += 1;
      return { href: 'https://app.example/desktop/' };
    },
  });
  const replicaA = 'affine-cloud@https%3A%2F%2Fapp.example|a:workspace:ws';
  const replicaB = 'affine-cloud@https%3A%2F%2Fapp.example|b:workspace:ws';

  search.openReplica('cloud-a', 'ws', replicaA);
  search.closeReplica('cloud-a', replicaA);
  await search.forgetStore(replicaA);
  assert.equal(locationReads, 0);
  assert.equal(created.length, 0);

  search.openReplica('cloud-a', 'ws', replicaA);
  search.openReplica('cloud-b', 'ws', replicaB);
  assert.deepEqual(await search.searchBlocks('cloud-a', 'alpha'), []);
  assert.equal(locationReads, 1);
  assert.equal(created.length, 1);

  const countBeforeMismatch = created[0].messages.length;
  search.closeReplica('cloud-a', replicaB);
  assert.equal(created[0].messages.length, countBeforeMismatch);

  search.closeReplica('cloud-a', replicaA);
  assert.deepEqual(created[0].messages.at(-1), {
    type: 'release',
    dbName: replicaA,
  });

  await search.forgetStore(replicaB);
  assert.deepEqual(created[0].messages.at(-1), {
    type: 'forget',
    id: created[0].messages.at(-1).id,
    dbName: replicaB,
  });
});

void test('forgetStore deletes persisted search cache snapshots across reloads without starting a worker', async t => {
  for (const hasDatabasesApi of [true, false]) {
    await t.test(`databases=${hasDatabasesApi}`, async () => {
      const memory = createMemoryIdbFactory();
      const targetDb = 'local:workspace:deleted-ws';
      const keptDb = 'local:workspace:kept-ws';
      const cache = await openSearchCache(memory);
      const tx = cache.transaction(SEARCH_CACHE_STORE, 'readwrite');
      tx.objectStore(SEARCH_CACHE_STORE).put({
        key: targetDb,
        bytes: Uint8Array.of(1, 2, 3),
      });
      tx.objectStore(SEARCH_CACHE_STORE).put({
        key: keptDb,
        bytes: Uint8Array.of(4, 5, 6),
      });
      tx.commit();
      await new Promise((resolve, reject) => {
        tx.oncomplete = resolve;
        tx.onabort = () => reject(tx.error);
      });
      cache.close();

      let workerCalls = 0;
      class FakeWorker {
        constructor() {
          workerCalls += 1;
        }
      }
      let locationReads = 0;
      const indexedDB = hasDatabasesApi
        ? memory
        : { open: (...args) => memory.open(...args) };
      const search = createDesktopSearch({
        Worker: FakeWorker,
        indexedDB,
        get location() {
          locationReads += 1;
          return { href: 'https://app.example/desktop/' };
        },
      });

      // Closing a replica before any search must not load the client or touch the cache.
      search.openReplica('cloud-a', 'ws', keptDb);
      search.closeReplica('cloud-a', keptDb);
      assert.equal(locationReads, 0);
      assert.equal(workerCalls, 0);

      // Forgetting a store with an existing cache deletes only its snapshot with 0 Worker starts.
      await search.forgetStore(targetDb);
      assert.equal(workerCalls, 0);

      const records = memory
        .getMeta(SEARCH_CACHE_DB)
        .stores.get(SEARCH_CACHE_STORE).records;
      const keys = [...records.values()].map(({ key }) => key);
      assert.deepEqual(keys, [keptDb]);
    });
  }
});

void test('cloud replica searchBlocks flushes pending writes before searching and aborts if closed during flush', async () => {
  const created = [];
  const events = [];
  class FakeWorker {
    constructor() {
      this.messages = [];
      created.push(this);
    }
    postMessage(message) {
      this.messages.push(message);
      if (message.type === 'search') {
        events.push(['search', message.dbName, message.query, message.changed]);
        queueMicrotask(() =>
          this.onmessage({
            data: {
              type: 'hits',
              id: message.id,
              hits: [{ docId: 'doc-1', blockId: 'b-1', snippet: [] }],
            },
          })
        );
      }
    }
    terminate() {}
  }

  const search = createDesktopSearch({
    Worker: FakeWorker,
    indexedDB: createMemoryIdbFactory(),
  });
  const replicaA = 'affine-cloud@https%3A%2F%2Fapp.example|a:workspace:ws';
  const replicaB = 'affine-cloud@https%3A%2F%2Fapp.example|b:workspace:ws';

  let writes = 0;
  let incrementOnFlush = true;
  let flushGate = Promise.withResolvers();
  search.openReplica('cloud-a', 'ws', replicaA, {
    flush: async () => {
      events.push(['flush-start', replicaA]);
      await flushGate.promise;
      if (incrementOnFlush) writes += 1;
      events.push(['flush-done', replicaA]);
    },
    committedWrites: () => writes,
  });

  const pendingSearch = search.searchBlocks('cloud-a', 'alpha');
  await turn();
  assert.equal(created.length, 0);
  assert.deepEqual(events, [['flush-start', replicaA]]);

  flushGate.resolve();
  assert.equal((await pendingSearch)?.length, 1);
  assert.deepEqual(events, [
    ['flush-start', replicaA],
    ['flush-done', replicaA],
    ['search', replicaA, 'alpha', true],
  ]);

  // Second search with no new writes passes changed=false after flush.
  incrementOnFlush = false;
  flushGate = Promise.withResolvers();
  const second = search.searchBlocks('cloud-a', 'beta');
  await turn();
  assert.deepEqual(events.slice(3), [['flush-start', replicaA]]);
  flushGate.resolve();
  assert.equal((await second)?.[0].docId, 'doc-1');
  assert.deepEqual(events.at(-1), ['search', replicaA, 'beta', false]);

  // Search still succeeds when replica flush rejects.
  search.openReplica('cloud-a', 'ws', replicaA, {
    flush: () => Promise.reject(new Error('flush failed')),
    committedWrites: () => writes,
  });
  assert.equal(
    (await search.searchBlocks('cloud-a', 'gamma'))?.[0].docId,
    'doc-1'
  );
  assert.deepEqual(events.at(-1), ['search', replicaA, 'gamma', false]);

  // Closing the replica while flush is in-flight cancels the search.
  const closeGate = Promise.withResolvers();
  search.openReplica('cloud-b', 'ws', replicaB, () => {
    events.push(['flush-start', replicaB]);
    return closeGate.promise;
  });
  const canceled = search.searchBlocks('cloud-b', 'delta');
  await turn();
  search.closeReplica('cloud-b', replicaB);
  closeGate.resolve();
  assert.equal(await canceled, null);
  assert.ok(!events.some(([kind, db]) => kind === 'search' && db === replicaB));
});

void test('createDesktopCloud flushes before search and drains every queued transaction on close', async t => {
  const memory = createMemoryIdbFactory();
  const origin = 'https://app.example';
  const db = await openWorkspaceIdb(
    {
      flavour: 'affine-cloud',
      type: 'workspace',
      id: 'ws-cloud',
      account: { origin, userId: 'user-1' },
    },
    { indexedDB: memory }
  );
  t.after(() => db.close());
  const expectedDb = formatIdbName({
    flavour: 'affine-cloud',
    type: 'workspace',
    id: 'ws-cloud',
    account: { origin, userId: 'user-1' },
  });
  let holdCommits = false;
  /** @type {Array<() => void>} */
  const heldCommits = [];
  const transaction = db.transaction.bind(db);
  t.mock.method(db, 'transaction', (stores, mode) => {
    const tx = transaction(stores, mode);
    if (mode === 'readwrite' && holdCommits) {
      const commit = tx.commit.bind(tx);
      tx.commit = () => {
        heldCommits.push(commit);
      };
    }
    return tx;
  });
  const indexedDB = {
    open(name, version) {
      if (name !== expectedDb) return memory.open(name, version);
      const req = { result: db };
      queueMicrotask(() => req.onsuccess?.({ target: req }));
      return req;
    },
    databases: () => memory.databases(),
  };

  const created = [];
  const storedAtSearch = [];
  class FakeWorker {
    constructor() {
      this.messages = [];
      created.push(this);
    }
    postMessage(message) {
      this.messages.push(message);
      if (message.type === 'search') {
        const records = memory
          .getMeta(message.dbName)
          ?.stores.get('updates')?.records;
        const docs = records
          ? [...records.values()].map(({ value }) => value.docId)
          : [];
        storedAtSearch.push({ changed: message.changed, docs });
        queueMicrotask(() =>
          this.onmessage({
            data: {
              type: 'hits',
              id: message.id,
              hits: [{ docId: 'doc-1', blockId: 'b-1', snippet: [] }],
            },
          })
        );
      }
    }
    terminate() {}
  }

  const search = createDesktopSearch({ Worker: FakeWorker, indexedDB });
  let capturedHooks;
  const searchSpy = {
    openReplica(shellId, workspaceId, dbName, hooks) {
      capturedHooks = hooks;
      search.openReplica(shellId, workspaceId, dbName, hooks);
    },
    closeReplica: (shellId, dbName) => search.closeReplica(shellId, dbName),
    forgetStore: dbName => search.forgetStore(dbName),
  };
  const cloud = createDesktopCloud(
    {
      indexedDB,
      BroadcastChannel: createBroadcastBus(),
      crypto: globalThis.crypto,
      WebSocket: class {},
      setTimeout,
    },
    origin,
    undefined,
    async () => {},
    searchSpy
  );

  const replica = await cloud.openWorkspace(
    origin,
    'user-1',
    'ws-cloud',
    'cloud-a'
  );
  assert.equal(typeof capturedHooks?.flush, 'function');
  assert.equal(typeof capturedHooks?.committedWrites, 'function');
  await capturedHooks.flush();

  holdCommits = true;
  replica.persist(
    [{ docId: 'doc-1', bin: Uint8Array.of(1, 2), local: false }],
    []
  );
  replica.persist(
    [{ docId: 'doc-2', bin: Uint8Array.of(3, 4), local: false }],
    []
  );
  await turn();
  assert.equal(heldCommits.length, 1);

  const firstSearch = search.searchBlocks('cloud-a', 'alpha');
  await turn();
  assert.equal(created.length, 0);

  heldCommits.shift()();
  await turn();
  assert.equal(created.length, 0);
  assert.equal(heldCommits.length, 1);

  heldCommits.shift()();
  assert.equal((await firstSearch)?.[0].docId, 'doc-1');
  assert.deepEqual(storedAtSearch, [
    { changed: true, docs: ['doc-1', 'doc-2'] },
  ]);

  assert.equal(
    (await search.searchBlocks('cloud-a', 'beta'))?.[0].docId,
    'doc-1'
  );
  assert.deepEqual(storedAtSearch.at(-1), {
    changed: false,
    docs: ['doc-1', 'doc-2'],
  });

  replica.persist(
    [
      {
        docId: 'doc-3',
        bin: Uint8Array.of(5),
        catalogAt: 50,
        catalogTicket: 1,
      },
    ],
    []
  );
  replica.persist([
    { docId: 'doc-4', bin: Uint8Array.of(6), writeSeq: 1, local: true },
    { invalidateAll: true, invalidateCatalog: [], catalogTicket: 2 },
  ]);
  await turn();
  assert.equal(heldCommits.length, 1);
  let flushSettled = false;
  const pendingFlush = capturedHooks.flush().then(() => {
    flushSettled = true;
  });
  await turn();
  assert.equal(flushSettled, false);

  replica.close();
  await turn();
  assert.equal(flushSettled, false);
  heldCommits.shift()();
  await turn();
  assert.equal(flushSettled, false);
  assert.equal(heldCommits.length, 1);
  heldCommits.shift()();
  await pendingFlush;
  assert.equal(flushSettled, true);
  const durable = memory.getMeta(expectedDb).stores;
  assert.ok(
    [...durable.get('updates').records.values()].some(
      ({ value }) => value.docId === 'doc-4'
    )
  );
  assert.ok(
    ![...durable.get('peerClocks').records.values()].some(
      ({ value }) => value.peer === 'web-desktop:catalog'
    )
  );
});

void test('createDesktopCloud caches workspace names per account and returns a valid replica handle', async () => {
  const origin = 'https://app.example.test';
  const storageMap = new Map();
  const localStorage = {
    getItem: key => (storageMap.has(key) ? storageMap.get(key) : null),
    setItem: (key, value) => storageMap.set(key, String(value)),
    removeItem: key => storageMap.delete(key),
  };
  let channelConstructed = 0;
  const BaseBus = createBroadcastBus();
  class TrackingChannel extends BaseBus {
    constructor(name) {
      super(name);
      channelConstructed += 1;
    }
  }
  const memory = createMemoryIdbFactory();
  const cloud = createDesktopCloud(
    {
      indexedDB: memory,
      BroadcastChannel: TrackingChannel,
      localStorage,
      crypto: globalThis.crypto,
      WebSocket: class {},
      setTimeout,
    },
    origin,
    undefined,
    async () => {}
  );

  assert.deepEqual(cloud.loadWorkspaceNames('u-1'), []);
  cloud.saveWorkspaceName('u-1', 'ws-1', '  AFFiNE Engineering  ');
  cloud.saveWorkspaceName('u-1', 'ws-2', 'Product Docs');
  cloud.saveWorkspaceName('u-1', '__proto__', 'Polluted');
  cloud.saveWorkspaceName('u-1', 'constructor', 'Polluted');
  cloud.saveWorkspaceName('u-1', 'prototype', 'Polluted');
  cloud.saveWorkspaceName('u-2', 'ws-1', 'Other Account');
  assert.deepEqual(cloud.loadWorkspaceNames('u-1'), [
    ['ws-1', 'AFFiNE Engineering'],
    ['ws-2', 'Product Docs'],
  ]);
  assert.deepEqual(cloud.loadWorkspaceNames('u-2'), [
    ['ws-1', 'Other Account'],
  ]);
  cloud.removeWorkspaceName('u-1', 'ws-1');
  assert.deepEqual(cloud.loadWorkspaceNames('u-1'), [['ws-2', 'Product Docs']]);
  cloud.clearWorkspaceNames('u-1');
  assert.deepEqual(cloud.loadWorkspaceNames('u-1'), []);
  assert.deepEqual(cloud.loadWorkspaceNames('u-2'), [
    ['ws-1', 'Other Account'],
  ]);

  const replica = await cloud.openWorkspace(
    origin,
    'u-1',
    'ws-live',
    'cloud-live'
  );
  assert.equal(typeof replica.connect, 'function');
  assert.equal(typeof replica.frames, 'function');
  assert.equal(typeof replica.persist, 'function');
  assert.equal(typeof replica.close, 'function');
  assert.ok(channelConstructed >= 1);
  replica.close();
});

void test('workspace profile reads one scoped blob and keeps a durable upload for the writer tab', async () => {
  const origin = 'https://app.example.test';
  const id = 'ws-profile';
  const memory = createMemoryIdbFactory();
  const document = { cookie: 'affine_user_id=lin' };
  let lockHeld = false;
  const locks = {
    request(name, options, callback) {
      if (lockHeld) {
        return new Promise(resolve => {
          options.signal.addEventListener('abort', () => resolve(), {
            once: true,
          });
        });
      }
      lockHeld = true;
      return Promise.resolve(callback({ name })).finally(() => {
        lockHeld = false;
      });
    },
  };
  const cloud = createDesktopCloud(
    {
      indexedDB: memory,
      BroadcastChannel: createBroadcastBus(),
      document,
      crypto: globalThis.crypto,
      WebSocket: class {},
      setTimeout,
    },
    origin,
    locks,
    async () => {}
  );
  const writer = await cloud.openWorkspace(origin, 'lin', id, 'shell-lin');
  const otherTab = await cloud.openWorkspace(origin, 'lin', id, 'shell-lin');
  assert.equal(writer.canWrite(), true);
  assert.equal(otherTab.canWrite(), false);
  const photo = Uint8Array.of(1, 2, 3);
  const source = photo.slice();
  const commit = otherTab.writeProfileBlob('photo', 'image/png', source, false);
  source.fill(0);
  await commit;

  assert.deepEqual(await writer.pendingBlobUploads(), [
    ['photo', 'image/png', photo],
  ]);
  assert.deepEqual(await cloud.readProfileBlob('lin', id, 'photo'), photo);
  const stores = await memory.databases();
  assert.equal(await cloud.readProfileBlob('alex', id, 'photo'), null);
  assert.equal(await cloud.readProfileBlob(undefined, id, 'photo'), null);
  assert.deepEqual(await cloud.readProfileRoot('alex', id), []);
  assert.deepEqual(await memory.databases(), stores);
  await writer.writeProfileBlob('photo', 'image/png', photo, true);
  assert.deepEqual(await otherTab.pendingBlobUploads(), []);

  writer.persist([{ docId: id, bin: Uint8Array.of(7), local: true }], []);
  await turn();
  assert.deepEqual(await cloud.readProfileRoot('lin', id), [Uint8Array.of(7)]);

  document.cookie = 'affine_user_id=alex';
  await assert.rejects(
    otherTab.writeProfileBlob('other', 'image/png', photo, false),
    /Session changed/
  );
  otherTab.close();
  writer.close();
  assert.deepEqual(await cloud.readProfileBlob('lin', id, 'photo'), photo);
  assert.equal(await cloud.readProfileBlob('lin', id, 'other'), null);
});

void test('the desktop asks for a session check when the network or an idle page comes back', () => {
  /** @type {Map<string, () => void>} */
  const windowListeners = new Map();
  /** @type {Map<string, () => void>} */
  const documentListeners = new Map();
  let time = 1_000;
  let checks = 0;
  const env = {
    navigator: { onLine: true },
    document: {
      visibilityState: 'visible',
      addEventListener: (type, listener) =>
        documentListeners.set(type, listener),
    },
    addEventListener: (type, listener) => windowListeners.set(type, listener),
  };
  watchSessionChecks(
    env,
    () => checks++,
    () => time
  );
  const show = () => {
    env.document.visibilityState = 'hidden';
    documentListeners.get('visibilitychange')?.();
    env.document.visibilityState = 'visible';
    documentListeners.get('visibilitychange')?.();
  };
  for (const [step, run, expected] of [
    ['visible within the hour after the start', () => show(), 0],
    ['online', () => windowListeners.get('online')?.(), 1],
    [
      'visible within the hour after the check',
      () => {
        time += SESSION_CHECK_INTERVAL_MS - 1;
        show();
      },
      1,
    ],
    [
      'visible one hour after the check',
      () => {
        time += 1;
        show();
      },
      2,
    ],
    [
      'visible while offline',
      () => {
        time += SESSION_CHECK_INTERVAL_MS;
        env.navigator.onLine = false;
        show();
      },
      2,
    ],
    [
      'online again',
      () => {
        env.navigator.onLine = true;
        windowListeners.get('online')?.();
      },
      3,
    ],
  ]) {
    run();
    assert.equal(checks, expected, step);
  }
});

void test('replica frames wake the desktop once a microtask, and a replaced connection wakes nothing', async () => {
  const origin = 'https://app.example.test';
  /** @type {FakeSocket[]} */
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    readyState = 1;
    /** @type {Map<string, (event: any) => void>} */
    listeners = new Map();
    constructor() {
      sockets.push(this);
    }
    addEventListener(type, listener) {
      this.listeners.set(type, listener);
    }
    close() {}
    send() {}
    emit(type, event = {}) {
      this.listeners.get(type)?.(event);
    }
  }
  const cloud = createDesktopCloud(
    {
      indexedDB: createMemoryIdbFactory(),
      BroadcastChannel: createBroadcastBus(),
      crypto: globalThis.crypto,
      document: { cookie: 'affine_user_id=u-1' },
      WebSocket: FakeSocket,
      setTimeout,
    },
    origin,
    undefined,
    async () => {}
  );
  let wakes = 0;
  cloud.setWake(() => wakes++);
  const replica = await cloud.openWorkspace(origin, 'u-1', 'ws-1', 'cloud-1');
  replica.connect('/socket.io/?EIO=4&transport=websocket');
  const [first] = sockets;
  first.emit('open');
  first.emit('message', { data: '42["space:broadcast-doc-update",{}]' });
  first.emit('message', { data: new ArrayBuffer(2) });
  assert.equal(wakes, 0, 'the wake waits for a microtask');
  await Promise.resolve();
  assert.equal(wakes, 1, 'frames before the wake share it');
  const batch = replica.events();
  assert.equal(batch.length, 3);
  assert.equal(batch[0], undefined);
  assert.equal(typeof batch[1], 'string');

  replica.connect('/socket.io/?EIO=4&transport=websocket');
  first.emit('message', { data: 'late frame of the replaced socket' });
  await Promise.resolve();
  assert.equal(wakes, 1);
  assert.deepEqual(replica.events(), []);
  sockets[1].emit('message', { data: 'frame' });
  await Promise.resolve();
  assert.equal(wakes, 2);
  replica.close();
});

void test('staged desktop HTML manifest resolves hashed light/dark illustrations on disk and handles missing fetch, sync throw, and timeout', async t => {
  const root = await mkdtemp(join(tmpdir(), 'affine-desktop-illustrations-'));
  t.after(() => rm(root, { recursive: true, force: true }));

  // Build minimal valid Wasm modules for stageCanaryDualShell.
  const makeWasm = exportsList => {
    const typeSec = [0x01, 0x04, 0x01, 0x60, 0x00, 0x00];
    const funcBody = [0x02, 0x00, 0x0b];
    const funcs = exportsList.filter(e => e !== 'memory');
    const funcSec = [
      0x03,
      funcs.length + 1,
      funcs.length,
      ...funcs.map(() => 0x00),
    ];
    const memSec = [0x05, 0x03, 0x01, 0x00, 0x01];
    const expEntries = [];
    let fIdx = 0;
    for (const name of exportsList) {
      const nameBytes = [...Buffer.from(name, 'utf8')];
      if (name === 'memory') {
        expEntries.push(nameBytes.length, ...nameBytes, 0x02, 0x00);
      } else {
        expEntries.push(nameBytes.length, ...nameBytes, 0x00, fIdx++);
      }
    }
    const expSec = [
      0x07,
      ...encodeUleb(expEntries.length + 1),
      exportsList.length,
      ...expEntries,
    ];
    const codeEntries = funcs.flatMap(() => funcBody);
    const codeSec = [
      0x0a,
      ...encodeUleb(codeEntries.length + 1),
      funcs.length,
      ...codeEntries,
    ];
    const padSize = 10500;
    const customPayload = [0x03, 0x70, 0x61, 0x64, ...Buffer.alloc(padSize)];
    const customSec = [
      0x00,
      ...encodeUleb(customPayload.length),
      ...customPayload,
    ];
    return Buffer.from([
      0x00,
      0x61,
      0x73,
      0x6d,
      0x01,
      0x00,
      0x00,
      0x00,
      ...typeSec,
      ...funcSec,
      ...memSec,
      ...expSec,
      ...codeSec,
      ...customSec,
    ]);
  };
  const encodeUleb = n => {
    const out = [];
    let v = n;
    do {
      let b = v & 0x7f;
      v >>>= 7;
      if (v !== 0) b |= 0x80;
      out.push(b);
    } while (v !== 0);
    return out;
  };

  const wasmDir = join(root, 'wasm');
  const pkgDir = join(wasmDir, 'pkg');
  const desktopSrcDir = join(root, 'desktop-src');
  const legacyDir = join(root, 'legacy');
  const outDir = join(root, 'out');
  await mkdir(pkgDir, { recursive: true });
  await mkdir(join(desktopSrcDir, 'desktop'), { recursive: true });
  await mkdir(legacyDir, { recursive: true });
  await writeFile(
    join(legacyDir, 'index.html'),
    '<!doctype html><html></html>'
  );
  await writeFile(join(legacyDir, 'app.js'), 'export {};\n');
  await writeFile(
    join(legacyDir, 'assets-manifest.json'),
    '{"publicPath":"/mobile-legacy/","css":[],"js":["app.js"]}\n'
  );

  const workerWasm = makeWasm(['memory', 'prepare', 'invoke', 'output_ptr']);
  for (const kind of ['mermaid', 'math', 'typst', 'pdf']) {
    await writeFile(join(wasmDir, `${kind}.wasm`), workerWasm);
  }
  await writeFile(
    join(pkgDir, 'playground_bg.wasm'),
    makeWasm(['merge_updates_v1', 'extract_subdoc_ids'])
  );
  await writeFile(
    join(pkgDir, 'playground.js'),
    'export function merge_updates_v1() {}\nexport function extract_subdoc_ids() {}\n'
  );
  await writeFile(
    join(desktopSrcDir, 'desktop/index.html'),
    await readFile(desktopHtml, 'utf8')
  );

  stageCanaryDualShell({
    outDir,
    wasmDir,
    legacyDir,
    desktopDir: desktopSrcDir,
  });

  const stagedDesktopHtml = await readFile(
    join(outDir, 'desktop/index.html'),
    'utf8'
  );
  assert.match(stagedDesktopHtml, /media-src 'self' blob:;/);
  const manifestMatch = stagedDesktopHtml.match(
    /<script id="affine-desktop-manifest" type="application\/json">([\s\S]*?)<\/script>/
  );
  assert.ok(
    manifestMatch,
    'staged desktop/index.html must contain #affine-desktop-manifest'
  );
  const stagedManifest = JSON.parse(manifestMatch[1]);
  assert.equal(Object.keys(stagedManifest.illustrations || {}).length, 10);

  const lock = JSON.parse(
    await readFile(
      new URL('../../../../ui/tokens/illustrations.lock', import.meta.url),
      'utf8'
    )
  );
  const lockShaByKey = new Map(
    lock.bundled_files.map(entry => [
      entry.path.replace(/^illustrations\//, '').replace(/\.png$/, ''),
      entry.sha256,
    ])
  );

  const completed = [];
  const fetchedUrls = [];
  const env = {
    __AFFINE_ILLUSTRATION_ASSETS__: stagedManifest.illustrations,
    location: {
      href: 'https://app.affine.pro/desktop/',
      origin: 'https://app.affine.pro',
    },
    fetch: async url => {
      fetchedUrls.push(url);
      const diskPath = join(outDir, String(url).replace(/^\/+/, ''));
      assert.ok(
        existsSync(diskPath),
        `staged illustration missing on disk: ${diskPath}`
      );
      const bytes = await readFile(diskPath);
      return {
        ok: true,
        status: 200,
        arrayBuffer: async () =>
          bytes.buffer.slice(
            bytes.byteOffset,
            bytes.byteOffset + bytes.byteLength
          ),
      };
    },
  };
  const wasm = {
    default: async () => {},
    register_web_desktop_font: () => {},
    web_desktop_workspace_ids: () => [],
    wasm_desktop_main: () => {},
    complete_web_desktop_illustration: (key, reqId, status, bytes) => {
      completed.push({ key, reqId, status, bytes: Buffer.from(bytes) });
    },
  };
  await startDesktop(
    wasm,
    [],
    '',
    false,
    { registerFont: () => {} },
    async () => null,
    undefined,
    env
  );

  env.__affineFetchIllustration('collection-list.light', 11);
  env.__affineFetchIllustration('collection-list.dark', 12);
  await new Promise(resolve => setTimeout(resolve, 25));

  assert.equal(fetchedUrls.length, 2);
  assert.equal(completed.length, 2);
  for (const item of completed) {
    assert.equal(item.status, 200);
    const actualSha = createHash('sha256').update(item.bytes).digest('hex');
    assert.equal(
      actualSha,
      lockShaByKey.get(item.key),
      `${item.key} sha256 mismatch`
    );
  }

  // Missing fetch completes asynchronously (never synchronously inside render).
  const noFetchEnv = {
    __AFFINE_ILLUSTRATION_ASSETS__: stagedManifest.illustrations,
  };
  const noFetchEvents = [];
  await startDesktop(
    {
      ...wasm,
      complete_web_desktop_illustration: (k, id, status) =>
        noFetchEvents.push({ k, id, status }),
    },
    [],
    '',
    false,
    { registerFont: () => {} },
    async () => null,
    undefined,
    noFetchEnv
  );
  noFetchEnv.__affineFetchIllustration('docs.light', 21);
  assert.equal(
    noFetchEvents.length,
    0,
    'missing fetch must not complete synchronously'
  );
  await Promise.resolve();
  assert.deepEqual(noFetchEvents, [{ k: 'docs.light', id: 21, status: 0 }]);

  // Synchronous throw from fetch completes asynchronously with status 0.
  const throwEnv = {
    __AFFINE_ILLUSTRATION_ASSETS__: stagedManifest.illustrations,
    fetch: () => {
      throw new Error('sync boom');
    },
  };
  const throwEvents = [];
  await startDesktop(
    {
      ...wasm,
      complete_web_desktop_illustration: (k, id, status) =>
        throwEvents.push({ k, id, status }),
    },
    [],
    '',
    false,
    { registerFont: () => {} },
    async () => null,
    undefined,
    throwEnv
  );
  throwEnv.__affineFetchIllustration('docs.dark', 22);
  assert.equal(
    throwEvents.length,
    0,
    'sync fetch throw must not complete synchronously'
  );
  await Promise.resolve();
  assert.deepEqual(throwEvents, [{ k: 'docs.dark', id: 22, status: 0 }]);

  // Hanging fetch aborts on timeout and settles once with status 0.
  const timeoutEnv = {
    __AFFINE_ILLUSTRATION_ASSETS__: stagedManifest.illustrations,
    __AFFINE_ILLUSTRATION_TIMEOUT_MS__: 15,
    fetch: (_url, init) =>
      new Promise((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () =>
          reject(new Error('aborted'))
        );
      }),
  };
  const timeoutEvents = [];
  await startDesktop(
    {
      ...wasm,
      complete_web_desktop_illustration: (k, id, status) =>
        timeoutEvents.push({ k, id, status }),
    },
    [],
    '',
    false,
    { registerFont: () => {} },
    async () => null,
    undefined,
    timeoutEnv
  );
  timeoutEnv.__affineFetchIllustration('tag-list.light', 23);
  await new Promise(resolve => setTimeout(resolve, 40));
  assert.deepEqual(timeoutEvents, [{ k: 'tag-list.light', id: 23, status: 0 }]);
});

import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import {
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import * as Y from 'yjs';

import {
  closeBrowserResources,
  createChromiumHarness,
  openPageTarget,
} from '../scripts/chromium-harness.mjs';
import { connectCdpTarget } from '../scripts/verify-canary-dual-shell-e2e.mjs';
import { openSignIn } from '../scripts/verify-workerd-bundle-e2e.mjs';
import { writeWasmFixture } from './dual-shell-wasm-fixture.mjs';

async function listen(server) {
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  return 'http://127.0.0.1:' + server.address().port;
}

await test('sign-in consumes the provider configuration before checking the buttons', async t => {
  for (const sameOrigin of [true, false]) {
    await t.test(
      sameOrigin
        ? 'same origin shows Google'
        : 'cross-origin proxy hides Google',
      async () => {
        const requested = Promise.withResolvers();
        const release = Promise.withResolvers();
        let harness;
        let tab;
        let server;
        let url;
        try {
          server = createServer(async (req, res) => {
            const pathname = new URL(req.url, url).pathname;
            if (pathname === '/sign-in' || pathname === '/src/sign-in.js') {
              const html = pathname === '/sign-in';
              res.setHeader(
                'Content-Type',
                html ? 'text/html' : 'text/javascript'
              );
              res.end(
                readFileSync(
                  new URL(
                    html ? '../sign-in.html' : '../src/sign-in.js',
                    import.meta.url
                  )
                )
              );
              return;
            }
            res.setHeader('Content-Type', 'application/json');
            if (pathname === '/graphql') {
              requested.resolve();
              await release.promise;
              const serverConfig = {
                name: 'Local',
                baseUrl: sameOrigin ? url : 'https://upstream.example',
                features: ['OAuth'],
                oauthProviders: ['Google'],
              };
              res.end(JSON.stringify({ data: { serverConfig } }));
            } else {
              res.end('{}');
            }
          });
          url = await listen(server);
          harness = createChromiumHarness({ tmpPrefix: 'affine-provider-' });
          const port = await harness.launchChromium({
            args: ['--disable-gpu'],
          });
          const target = await openPageTarget(port);
          tab = await connectCdpTarget(target.webSocketDebuggerUrl);
          let settled = false;
          const ready = openSignIn(tab, url).finally(() => {
            settled = true;
          });
          await Promise.race([requested.promise, ready]);
          const form = await tab.send('Runtime.evaluate', {
            expression:
              "getEventListeners(document.querySelector('form')).submit.length > 0 && document.querySelector('#oauth-providers').hidden",
            includeCommandLineAPI: true,
            returnByValue: true,
          });
          assert.equal(form.result.value, true);
          assert.equal(
            settled,
            false,
            'Configuration response is still on hold'
          );
          release.resolve();
          const { config, ui } = await ready;
          assert.deepEqual(config.oauthProviders, ['Google']);
          assert.deepEqual(ui, {
            hidden: !sameOrigin,
            providers: sameOrigin ? ['Google'] : [],
          });
        } finally {
          release.resolve();
          await closeBrowserResources(harness, tab, server);
        }
      }
    );
  }
});

await test('the legacy CLI requires a mounted workspace document and reaps Chromium', async t => {
  const dir = mkdtempSync(join(tmpdir(), 'legacy-fixtures-'));
  const wasm = join(dir, 'wasm');
  const legacy = join(dir, 'legacy');
  const cli = fileURLToPath(
    new URL('../scripts/verify-canary-dual-shell-e2e.mjs', import.meta.url)
  );

  const rootDoc = new Y.Doc();
  const pages = new Y.Array();
  const pageEntry = new Y.Map();
  pageEntry.set('id', 'doc-cli');
  pages.push([pageEntry]);
  rootDoc.getMap('meta').set('pages', pages);
  const rootBin = Array.from(Y.encodeStateAsUpdate(rootDoc));

  const pageDoc = new Y.Doc();
  const pageBlock = new Y.Map();
  pageBlock.set('sys:id', 'block-root');
  pageBlock.set('sys:flavour', 'affine:page');
  pageDoc.getMap('blocks').set('block-root', pageBlock);
  const pageBin = Array.from(Y.encodeStateAsUpdate(pageDoc));

  const editorPage = script => `<!doctype html><div id="app">
    <div data-affine-editor-container="true" data-testid="editor-doc-cli" style="width:320px;height:480px;display:block;">
      <editor-host style="display:block;width:320px;height:480px;">Mounted</editor-host>
    </div>
  </div>
  <script>
    const writeWorkspace = async () => {
      const db = await new Promise((ok, fail) => {
        const req = indexedDB.open('local:workspace:ws-cli', 3);
        req.onupgradeneeded = () => {
          const d = req.result;
          d.createObjectStore('snapshots', { keyPath: 'docId' });
          const u = d.createObjectStore('updates', { keyPath: ['docId', 'createdAt'] });
          u.createIndex('docId', 'docId', { unique: false });
        };
        req.onsuccess = () => ok(req.result);
        req.onerror = () => fail(req.error);
      });
      const tx = db.transaction(['snapshots', 'updates'], 'readwrite');
      tx.objectStore('snapshots').put({ docId: 'ws-cli', bin: Uint8Array.from(${JSON.stringify(rootBin)}), createdAt: new Date(1000), updatedAt: new Date(1000) });
      tx.objectStore('updates').put({ docId: 'doc-cli', bin: Uint8Array.from(${JSON.stringify(pageBin)}), createdAt: new Date(2000) });
      db.close();
    };
    ${script}
  </script>`;
  // The shell moves to the document route with the History API, so only a
  // direct GET of the route shows whether the server can serve a deep link.
  const spaRoute =
    "history.replaceState(null, '', '/workspace/ws-cli/doc-cli');";

  const cases = [
    [
      'valid workspace document',
      {
        redirectTo: '/workspace/ws-cli/doc-cli',
        html: editorPage('writeWorkspace();'),
      },
      null,
    ],
    [
      'deep-link-404',
      { html: editorPage(spaRoute + 'writeWorkspace();') },
      /Legacy shell HTTP 404: http:\/\/127\.0\.0\.1:\d+\/workspace\/ws-cli\/doc-cli/,
    ],
    [
      'route-lost',
      {
        // The first read-only IndexedDB probe of the verifier (an open without
        // a version) moves the shell back to the Retry route before the
        // workspace is written.
        html: editorPage(`${spaRoute}
          const open = indexedDB.open.bind(indexedDB);
          indexedDB.open = (...args) => {
            const req = open(...args);
            if (args.length === 1) {
              indexedDB.open = open;
              history.replaceState(null, '', '/');
              document.querySelector('#app').innerHTML = '<button>Retry</button>';
              writeWorkspace();
            }
            return req;
          };`),
      },
      /Legacy shell lost the mounted document \/workspace\/ws-cli\/doc-cli: Legacy shell route "\/" is not a valid/,
    ],
    [
      'retry button on root',
      {
        html: '<!doctype html><div id="app"><button>Retry</button></div>',
      },
      /not a valid \/workspace\/<wsId>\/<docId> path/,
    ],
    [
      'exception after progress',
      {
        html: '<!doctype html><div id="app"><script>document.querySelector("#app").append(document.createElement("progress"));throw Error("editor startup failed")</script></div>',
      },
      /editor startup failed/,
    ],
    [
      'missing entry',
      {
        html: '<!doctype html><div id="app"><script type="module" src="/missing.js"></script></div>',
      },
      /404.*missing\.js/,
    ],
    [
      'invalid module',
      {
        html: '<!doctype html><div id="app"><script type="module">const =</script></div>',
      },
      /SyntaxError/,
    ],
    [
      'editor DOM without IndexedDB',
      {
        redirectTo: '/workspace/ws-no-db/doc-cli',
        html: '<!doctype html><div id="app"><div data-affine-editor-container="true" data-testid="editor-doc-cli" style="width:320px;height:480px;display:block;"><editor-host>Mounted</editor-host></div></div>',
      },
      /IndexedDB database does not exist: local:workspace:ws-no-db/,
    ],
  ];
  try {
    mkdirSync(wasm);
    mkdirSync(legacy);
    writeWasmFixture(wasm);
    for (const [name, fixture, error] of cases) {
      await t.test(name, async () => {
        let server;
        let pid;
        const temp = mkdtempSync('/tmp/v-');
        const index = join(legacy, 'index.html');
        try {
          writeFileSync(index, fixture.html);
          server = createServer((req, res) => {
            const pathname = new URL(req.url, 'http://localhost').pathname;
            const work = readdirSync(temp).find(value =>
              value.startsWith('affine-canary-')
            );
            if (work) {
              const lock = readlinkSync(
                join(temp, work, 'chrome-profile', 'SingletonLock')
              );
              pid = Number(lock.slice(lock.lastIndexOf('-') + 1));
            }
            if (pathname === '/' && fixture.redirectTo) {
              res.writeHead(302, {
                Location: fixture.redirectTo,
                'Set-Cookie': 'affine_shell=legacy; Path=/',
              });
              res.end();
              return;
            }
            if (pathname !== '/' && pathname !== fixture.redirectTo) {
              res.writeHead(404).end();
              return;
            }
            res.writeHead(200, {
              'Content-Type': 'text/html',
              'Set-Cookie': 'affine_shell=legacy; Path=/',
            });
            res.end(readFileSync(index));
          });
          const url = await listen(server);
          const run = promisify(execFile)(
            process.execPath,
            [
              cli,
              '--legacy-dir',
              legacy,
              '--wasm-dir',
              wasm,
              '--base-url',
              url,
            ],
            {
              env: {
                ...process.env,
                TMPDIR: temp,
                AFFINE_LEGACY_CONTROL_TIMEOUT_MS: '2000',
              },
            }
          );
          if (error) {
            await assert.rejects(run, failure => {
              assert.equal(failure.code, 1);
              assert.match(failure.stderr, error);
              return true;
            });
          } else {
            const { stdout } = await run;
            assert.match(stdout, /mounted on the legacy route/);
            assert.match(
              stdout,
              /"reopened":\{"pathname":"\/workspace\/ws-cli\/doc-cli","workspaceDbNames":\["local:workspace:ws-cli"\]\}/
            );
          }
          assert.ok(pid > 0);
          assert.throws(() => process.kill(-pid, 0), { code: 'ESRCH' });
          assert.deepEqual(readdirSync(temp), []);
        } finally {
          await closeBrowserResources(undefined, undefined, server);
          rmSync(temp, { recursive: true, force: true });
        }
      });
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

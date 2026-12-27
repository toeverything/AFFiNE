// @ts-check

import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { createServer } from 'node:http';
import test from 'node:test';

import * as Y from 'yjs';

import {
  closeBrowserResources,
  connectBrowserTarget,
  createChromiumHarness,
  openPageTarget,
  withIsolatedPage,
} from '../scripts/chromium-harness.mjs';
import {
  listLegacyWorkspaceDatabases,
  verifyLegacyWorkspaceReadiness,
} from '../scripts/legacy-workspace-readiness.mjs';
import { connectCdpTarget } from '../scripts/verify-canary-dual-shell-e2e.mjs';

/**
 * Encodes a real Yjs root workspace update whose `meta.pages` lists `docIds`.
 *
 * @param {string[]} docIds
 * @returns {number[]}
 */
function encodeRootDocUpdate(docIds) {
  const doc = new Y.Doc();
  const meta = doc.getMap('meta');
  const pages = new Y.Array();
  for (const id of docIds) {
    const entry = new Y.Map();
    entry.set('id', id);
    entry.set('title', 'Workspace Doc');
    pages.push([entry]);
  }
  meta.set('pages', pages);
  return Array.from(Y.encodeStateAsUpdate(doc));
}

/**
 * Encodes a real Yjs page document update with the requested block flavour.
 *
 * @param {string} flavour
 * @returns {number[]}
 */
function encodePageDocUpdate(flavour) {
  const doc = new Y.Doc();
  const blocks = doc.getMap('blocks');
  const pageBlock = new Y.Map();
  pageBlock.set('sys:id', 'block-root');
  pageBlock.set('sys:flavour', flavour);
  blocks.set('block-root', pageBlock);
  return Array.from(Y.encodeStateAsUpdate(doc));
}

/**
 * Returns a page expression that seeds a `local:workspace:<wsId>` IndexedDB
 * database inside the current origin.
 *
 * @param {string} wsId
 * @param {Array<{ store: 'snapshots' | 'updates', docId: string, bin: number[], createdAt?: number }>} records
 */
function seedWorkspaceScript(wsId, records) {
  return `(async () => {
    const dbName = ${JSON.stringify('local:workspace:' + wsId)};
    const records = ${JSON.stringify(records)};
    const db = await new Promise((resolve, reject) => {
      const req = indexedDB.open(dbName, 3);
      req.onupgradeneeded = () => {
        const d = req.result;
        if (!d.objectStoreNames.contains('snapshots')) {
          d.createObjectStore('snapshots', { keyPath: 'docId' });
        }
        if (!d.objectStoreNames.contains('updates')) {
          const store = d.createObjectStore('updates', { keyPath: ['docId', 'createdAt'] });
          store.createIndex('docId', 'docId', { unique: false });
        }
      };
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    try {
      const tx = db.transaction(['snapshots', 'updates'], 'readwrite');
      for (const rec of records) {
        const bytes = Uint8Array.from(rec.bin);
        if (rec.store === 'snapshots') {
          tx.objectStore('snapshots').put({
            docId: rec.docId,
            bin: bytes,
            createdAt: new Date(rec.createdAt ?? 1000),
            updatedAt: new Date(rec.createdAt ?? 1000),
          });
        } else {
          tx.objectStore('updates').put({
            docId: rec.docId,
            bin: bytes,
            createdAt: new Date(rec.createdAt ?? 2000),
          });
        }
      }
      await new Promise((resolve, reject) => {
        tx.oncomplete = () => resolve(true);
        tx.onabort = () => reject(tx.error || new Error('seed tx aborted'));
        tx.onerror = () => reject(tx.error || new Error('seed tx error'));
      });
    } finally {
      db.close();
    }
  })()`;
}

/**
 * Seeds a `local:workspace:<wsId>` IndexedDB database inside the current origin.
 *
 * @param {any} tab
 * @param {string} wsId
 * @param {Parameters<typeof seedWorkspaceScript>[1]} records
 */
async function seedWorkspaceDb(tab, wsId, records) {
  await tab.evalJs(seedWorkspaceScript(wsId, records));
}

/**
 * Returns root catalog and page records for a workspace whose catalog lists
 * `docIds` and whose page documents each hold an `affine:page` block.
 *
 * @param {string} wsId
 * @param {string[]} docIds
 * @returns {Parameters<typeof seedWorkspaceScript>[1]}
 */
function workspaceRecords(wsId, docIds) {
  return [
    { store: 'snapshots', docId: wsId, bin: encodeRootDocUpdate(docIds) },
    ...docIds.map(docId => ({
      store: /** @type {const} */ ('updates'),
      docId,
      bin: encodePageDocUpdate('affine:page'),
    })),
  ];
}

/**
 * Starts a local HTTP server and returns its base URL.
 *
 * @param {import('node:http').RequestListener} handler
 */
async function startMockServer(handler) {
  const server = createServer(handler);
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve(undefined));
  });
  const addr = server.address();
  assert.ok(addr && typeof addr === 'object');
  return { server, baseUrl: `http://127.0.0.1:${addr.port}` };
}

/**
 * Renders an editor HTML page matching frozen `@affine/mobile 0.27.5` selectors.
 *
 * @param {string} docId
 * @param {string} [extraScript]
 */
function editorHtml(docId, extraScript = '') {
  return `<!doctype html>
<html>
  <body>
    <div id="app">
      <div data-affine-editor-container="true" data-testid="editor-${docId}" style="width:320px;height:480px;display:block;">
        <editor-host style="display:block;width:320px;height:480px;">Mounted</editor-host>
      </div>
    </div>
    ${extraScript}
  </body>
</html>`;
}

await test('legacy workspace readiness rejects negative cases and passes positive cases with zero leaks', async t => {
  let hungRequestSeen = false;
  const negativeCases = [
    {
      name: 'negative 1: stays on / showing visible clickable Retry button even when another local:workspace:other exists',
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(tab, 'other', [
          {
            store: 'snapshots',
            docId: 'other',
            bin: encodeRootDocUpdate(['doc-other']),
          },
          {
            store: 'updates',
            docId: 'doc-other',
            bin: encodePageDocUpdate('affine:page'),
          },
        ]);

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/?shell=legacy&case=retry-root',
          }),
          /not a valid \/workspace\/<wsId>\/<docId> path/
        );

        const dbs = await listLegacyWorkspaceDatabases(tab);
        assert.deepEqual(
          dbs,
          ['local:workspace:other'],
          'Must not create any extra empty workspace database'
        );
      },
    },
    {
      name: 'negative 2: editor-host DOM exists but IndexedDB has no database for wsId (and leaves no empty DB behind)',
      async run(tab, baseUrl) {
        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/missing-ws/doc-1?shell=legacy',
          }),
          /IndexedDB database does not exist: local:workspace:missing-ws/
        );

        const dbs = await listLegacyWorkspaceDatabases(tab);
        assert.deepEqual(
          dbs,
          [],
          'onupgradeneeded abort must not leave an empty database behind'
        );
      },
    },
    {
      name: 'negative 3: route wsId does not match the database stored in IndexedDB',
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(tab, 'stored-ws', [
          {
            store: 'snapshots',
            docId: 'stored-ws',
            bin: encodeRootDocUpdate(['doc-1']),
          },
          {
            store: 'updates',
            docId: 'doc-1',
            bin: encodePageDocUpdate('affine:page'),
          },
        ]);

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/route-ws/doc-1?shell=legacy',
          }),
          /IndexedDB database does not exist: local:workspace:route-ws/
        );

        const dbs = await listLegacyWorkspaceDatabases(tab);
        assert.deepEqual(dbs, ['local:workspace:stored-ws']);
      },
    },
    {
      name: 'negative 4a: root workspace DB exists but meta.pages is missing target docId',
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(tab, 'ws-missing-doc', [
          {
            store: 'snapshots',
            docId: 'ws-missing-doc',
            bin: encodeRootDocUpdate(['another-doc']),
          },
          {
            store: 'updates',
            docId: 'target-doc',
            bin: encodePageDocUpdate('affine:page'),
          },
        ]);

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/ws-missing-doc/target-doc?shell=legacy',
          }),
          /meta\.pages does not contain "target-doc"/
        );
      },
    },
    {
      name: 'negative 4b: root workspace DB lists docId but page doc lacks affine:page block',
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(tab, 'ws-no-page-flavour', [
          {
            store: 'snapshots',
            docId: 'ws-no-page-flavour',
            bin: encodeRootDocUpdate(['doc-bad-flavour']),
          },
          {
            store: 'updates',
            docId: 'doc-bad-flavour',
            bin: encodePageDocUpdate('affine:paragraph'),
          },
        ]);

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath:
              '/workspace/ws-no-page-flavour/doc-bad-flavour?shell=legacy',
          }),
          /no block with sys:flavour === "affine:page"/
        );
      },
    },
    ...[
      {
        name: 'negative 5: shell falls back to Retry before IndexedDB persistence',
        delayMs: 0,
        fallback: true,
      },
      {
        name: 'slow initial response: reports the Retry route after the editor mounts',
        delayMs: 1100,
        fallback: true,
      },
      {
        name: 'slow initial response: reports missing IndexedDB when the editor stays mounted',
        delayMs: 1100,
        fallback: false,
      },
    ].map(({ name, delayMs, fallback }) => ({
      name,
      serve(pathname, res, headers) {
        if (pathname !== '/workspace/ws-lost/doc-lost') return false;
        // The first read-only probe can move the shell to Retry before the write.
        const respond = () =>
          res.writeHead(200, headers).end(
            editorHtml(
              'doc-lost',
              fallback
                ? `<script>
                const open = indexedDB.open.bind(indexedDB);
                indexedDB.open = (...args) => {
                  const req = open(...args);
                  if (args.length === 1) {
                    indexedDB.open = open;
                    history.replaceState(null, '', '/');
                    document.querySelector('#app').innerHTML = '<button>Retry</button>';
                    ${seedWorkspaceScript('ws-lost', workspaceRecords('ws-lost', ['doc-lost']))};
                  }
                  return req;
                };
              </script>`
                : ''
            )
          );
        if (delayMs) {
          // Delay the document response to exceed the 900 ms readiness budget.
          const timer = setTimeout(respond, delayMs);
          res.once('close', () => clearTimeout(timer));
        } else {
          respond();
        }
        return true;
      },
      async run(tab, baseUrl) {
        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/ws-lost/doc-lost?shell=legacy',
          }),
          fallback
            ? /Legacy shell lost the mounted document \/workspace\/ws-lost\/doc-lost: Legacy shell route "\/" is not a valid/
            : /IndexedDB database does not exist: local:workspace:ws-lost/
        );
        assert.deepEqual(
          await listLegacyWorkspaceDatabases(tab),
          fallback ? ['local:workspace:ws-lost'] : []
        );
      },
    })),
    {
      name: 'hung initial navigation: reports the pending document request',
      serve(pathname) {
        if (pathname !== '/hung') return false;
        hungRequestSeen = true;
        return true;
      },
      async run(tab, baseUrl) {
        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            navigationTimeoutMs: 1500,
            entryPath: '/hung',
          }),
          {
            message: `Legacy shell initial navigation timed out after 1500ms: ${baseUrl}/hung`,
          }
        );
        assert.ok(hungRequestSeen, 'The mock server must receive the request');
      },
    },
    {
      name: 'negative 6: catalog document picked on /home redirects to another document of the workspace',
      serve(pathname, res, headers) {
        if (pathname === '/workspace/ws-redirect/home') {
          res
            .writeHead(200, headers)
            .end('<!doctype html><div id="app"><h1>Workspace Home</h1></div>');
          return true;
        }
        if (pathname === '/workspace/ws-redirect/doc-a') {
          res
            .writeHead(302, {
              ...headers,
              Location: '/workspace/ws-redirect/doc-b',
            })
            .end();
          return true;
        }
        return false;
      },
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(
          tab,
          'ws-redirect',
          workspaceRecords('ws-redirect', ['doc-a', 'doc-b'])
        );

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/ws-redirect/home?shell=legacy',
          }),
          /Legacy shell doc "doc-b" does not match expected "doc-a"/
        );
      },
    },
    {
      name: 'negative 7: visible editor container without a mounted editor-host',
      serve(pathname, res, headers) {
        if (pathname !== '/workspace/ws-no-host/doc-no-host') return false;
        res
          .writeHead(200, headers)
          .end(
            '<!doctype html><div id="app"><div data-affine-editor-container="true" data-testid="editor-doc-no-host" style="width:320px;height:480px;display:block;">Loading</div></div>'
          );
        return true;
      },
      async run(tab, baseUrl) {
        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/ws-no-host/doc-no-host?shell=legacy',
          }),
          /Missing editor-host inside \[data-affine-editor-container\]\[data-testid="editor-doc-no-host"\]/
        );
      },
    },
    {
      name: 'negative 8: updates row whose createdAt is not a Date',
      async run(tab, baseUrl) {
        await tab.send('Page.navigate', { url: `${baseUrl}/seed` });
        await seedWorkspaceDb(tab, 'ws-bad-row', [
          {
            store: 'snapshots',
            docId: 'ws-bad-row',
            bin: encodeRootDocUpdate(['doc-bad-row']),
          },
        ]);
        await tab.evalJs(`new Promise((resolve, reject) => {
          const req = indexedDB.open('local:workspace:ws-bad-row');
          req.onerror = () => reject(req.error);
          req.onsuccess = () => {
            const db = req.result;
            const tx = db.transaction('updates', 'readwrite');
            tx.objectStore('updates').put({
              docId: 'doc-bad-row',
              bin: Uint8Array.from(${JSON.stringify(encodePageDocUpdate('affine:page'))}),
              createdAt: 2000,
            });
            tx.oncomplete = () => {
              db.close();
              resolve(true);
            };
            tx.onerror = () => reject(tx.error);
          };
        })`);

        await assert.rejects(
          verifyLegacyWorkspaceReadiness(tab, baseUrl, {
            timeoutMs: 900,
            entryPath: '/workspace/ws-bad-row/doc-bad-row?shell=legacy',
          }),
          /updates row of "doc-bad-row" needs a non-empty Uint8Array bin and a Date createdAt/
        );
      },
    },
  ];

  const negativeHarness = createChromiumHarness({
    tmpPrefix: 'affine-legacy-neg-',
  });
  let browser;
  try {
    const port = await negativeHarness.launchChromium({
      args: ['--disable-gpu'],
    });
    browser = await connectBrowserTarget(port);
    for (const tc of negativeCases) {
      await t.test(tc.name, async () => {
        const started = await startMockServer((req, res) => {
          const url = new URL(req.url ?? '/', 'http://127.0.0.1');
          const headers = {
            'Content-Type': 'text/html; charset=utf-8',
            'Set-Cookie': 'affine_shell=legacy; Path=/',
          };
          if (tc.serve?.(url.pathname, res, headers)) {
            return;
          }
          if (url.pathname === '/seed') {
            res
              .writeHead(200, headers)
              .end('<!doctype html><div id="app"></div>');
            return;
          }
          if (url.pathname === '/') {
            res
              .writeHead(200, headers)
              .end(
                '<!doctype html><div id="app"><button type="button" style="width:120px;height:40px">Retry</button></div>'
              );
            return;
          }
          const match = /^\/workspace\/([^/]+)\/([^/]+)$/.exec(url.pathname);
          if (match) {
            res.writeHead(200, headers).end(editorHtml(match[2]));
            return;
          }
          res.writeHead(404).end();
        });
        try {
          await withIsolatedPage(browser, connectCdpTarget, tab =>
            tc.run(tab, started.baseUrl)
          );
        } finally {
          // Close a mock connection even if it never sent response headers.
          const closing = closeBrowserResources(
            undefined,
            undefined,
            started.server
          );
          started.server.closeAllConnections();
          await closing;
        }
      });
    }
    const { browserContextIds } = await browser.send(
      'Target.getBrowserContexts'
    );
    assert.deepEqual(browserContextIds, []);
  } finally {
    await closeBrowserResources(negativeHarness, browser);
    assert.equal(
      existsSync(negativeHarness.workTmp),
      false,
      `Chromium harness temp directory leaked: ${negativeHarness.workTmp}`
    );
  }

  await t.test(
    'positive 1: direct arrival at /workspace/<wsId>/<docId> passes',
    async () => {
      let harness;
      let tab;
      let server;
      let workTmp;
      try {
        const wsId = 'ws-direct';
        const docId = 'doc-direct-1';
        const rootBin = encodeRootDocUpdate([docId]);
        const pageBin = encodePageDocUpdate('affine:page');

        const started = await startMockServer((req, res) => {
          const url = new URL(req.url ?? '/', 'http://127.0.0.1');
          const headers = {
            'Content-Type': 'text/html; charset=utf-8',
            'Set-Cookie': 'affine_shell=legacy; Path=/',
          };
          if (url.pathname === '/') {
            res.writeHead(302, {
              ...headers,
              Location: `/workspace/${wsId}/${docId}`,
            });
            res.end();
            return;
          }
          if (url.pathname === `/workspace/${wsId}/${docId}`) {
            res.writeHead(200, headers).end(
              editorHtml(
                docId,
                `<script>
                  (async () => {
                    const db = await new Promise((ok, fail) => {
                      const req = indexedDB.open(${JSON.stringify('local:workspace:' + wsId)}, 3);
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
                    tx.objectStore('snapshots').put({ docId: ${JSON.stringify(wsId)}, bin: Uint8Array.from(${JSON.stringify(rootBin)}), createdAt: new Date(1000), updatedAt: new Date(1000) });
                    tx.objectStore('updates').put({ docId: ${JSON.stringify(docId)}, bin: Uint8Array.from(${JSON.stringify(pageBin)}), createdAt: new Date(2000) });
                    db.close();
                  })();
                </script>`
              )
            );
            return;
          }
          res.writeHead(404).end();
        });
        server = started.server;
        harness = createChromiumHarness({ tmpPrefix: 'affine-legacy-p1-' });
        workTmp = harness.workTmp;
        const port = await harness.launchChromium({ args: ['--disable-gpu'] });
        const target = await openPageTarget(port);
        tab = await connectCdpTarget(target.webSocketDebuggerUrl);

        const result = await verifyLegacyWorkspaceReadiness(
          tab,
          started.baseUrl,
          { timeoutMs: 5000 }
        );
        assert.equal(result.wsId, wsId);
        assert.equal(result.docId, docId);
        assert.equal(result.navigatedFromHome, false);
        assert.deepEqual(result.catalogDocIds, [docId]);
      } finally {
        await closeBrowserResources(harness, tab, server);
        if (workTmp) {
          assert.equal(existsSync(workTmp), false);
        }
      }
    }
  );

  await t.test(
    'positive 2 & 3: fresh launch on /home navigates once to real docId, and same-profile reopen without welcome template keeps DB count unchanged',
    async () => {
      let harness;
      let tab;
      let reopenTab;
      let server;
      let workTmp;
      let allowWelcomeTemplate = true;
      let welcomeTemplateHitsDuringReopen = 0;

      try {
        const wsId = 'ws-home-flow';
        const docId = 'doc-from-catalog';
        const rootBin = encodeRootDocUpdate([docId]);
        const pageBin = encodePageDocUpdate('affine:page');

        const started = await startMockServer((req, res) => {
          const url = new URL(req.url ?? '/', 'http://127.0.0.1');
          const headers = {
            'Content-Type': 'text/html; charset=utf-8',
            'Set-Cookie': 'affine_shell=legacy; Path=/',
          };
          if (url.pathname === '/welcome-template.json') {
            if (!allowWelcomeTemplate) {
              welcomeTemplateHitsDuringReopen += 1;
              res.writeHead(404).end('template disabled');
              return;
            }
            res
              .writeHead(200, { 'Content-Type': 'application/json' })
              .end(JSON.stringify({ docId }));
            return;
          }
          if (url.pathname === '/') {
            res.writeHead(302, {
              ...headers,
              Location: `/workspace/${wsId}/home`,
            });
            res.end();
            return;
          }
          if (url.pathname === `/workspace/${wsId}/home`) {
            res.writeHead(200, headers).end(`<!doctype html>
              <div id="app"><h1>Workspace Home</h1></div>
              <script>
                (async () => {
                  const res = await fetch('/welcome-template.json');
                  if (!res.ok) throw new Error('welcome template failed: ' + res.status);
                  const db = await new Promise((ok, fail) => {
                    const req = indexedDB.open(${JSON.stringify('local:workspace:' + wsId)}, 3);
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
                  tx.objectStore('snapshots').put({ docId: ${JSON.stringify(wsId)}, bin: Uint8Array.from(${JSON.stringify(rootBin)}), createdAt: new Date(1000), updatedAt: new Date(1000) });
                  tx.objectStore('updates').put({ docId: ${JSON.stringify(docId)}, bin: Uint8Array.from(${JSON.stringify(pageBin)}), createdAt: new Date(2000) });
                  db.close();
                })();
              </script>`);
            return;
          }
          if (url.pathname === `/workspace/${wsId}/${docId}`) {
            res.writeHead(200, headers).end(editorHtml(docId));
            return;
          }
          res.writeHead(404).end();
        });

        server = started.server;
        harness = createChromiumHarness({ tmpPrefix: 'affine-legacy-p23-' });
        workTmp = harness.workTmp;
        const port = await harness.launchChromium({ args: ['--disable-gpu'] });

        // Positive 2: fresh launch lands on /workspace/<wsId>/home and navigates once.
        const target = await openPageTarget(port);
        tab = await connectCdpTarget(target.webSocketDebuggerUrl);
        const initial = await verifyLegacyWorkspaceReadiness(
          tab,
          started.baseUrl,
          { timeoutMs: 5000 }
        );
        assert.equal(initial.wsId, wsId);
        assert.equal(initial.docId, docId);
        assert.equal(initial.navigatedFromHome, true);
        const dbNamesBeforeReopen = await listLegacyWorkspaceDatabases(tab);
        assert.deepEqual(dbNamesBeforeReopen, [`local:workspace:${wsId}`]);

        // Positive 3: same profile reopens deep link with welcome template disabled.
        allowWelcomeTemplate = false;
        const reopenTarget = await openPageTarget(port);
        reopenTab = await connectCdpTarget(reopenTarget.webSocketDebuggerUrl);
        const reopened = await verifyLegacyWorkspaceReadiness(
          reopenTab,
          started.baseUrl,
          {
            mode: 'reopen',
            timeoutMs: 5000,
            expectedWsId: wsId,
            expectedDocId: docId,
            expectedWorkspaceDbCount: dbNamesBeforeReopen.length,
          }
        );
        assert.equal(reopened.wsId, wsId);
        assert.equal(reopened.docId, docId);
        assert.equal(reopened.navigatedFromHome, false);
        assert.deepEqual(reopened.workspaceDbNames, dbNamesBeforeReopen);
        assert.equal(welcomeTemplateHitsDuringReopen, 0);
      } finally {
        reopenTab?.close();
        await closeBrowserResources(harness, tab, server);
        if (workTmp) {
          assert.equal(existsSync(workTmp), false);
        }
      }
    }
  );
});

// Run with node --test after installing repository dependencies and Chromium.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { join } from 'node:path';
import test from 'node:test';

import {
  closeBrowserResources,
  createChromiumHarness,
  openPageTarget,
} from '../scripts/chromium-harness.mjs';
import { writeDefaultLegacyShell } from '../scripts/stage-canary-dual-shell.mjs';
import {
  assertSaveClocks,
  connectCdpTarget,
  gateSaveConnections,
  readSavedWorkspace,
  waitForCondition,
} from '../scripts/verify-canary-dual-shell-e2e.mjs';

await test('synthetic legacy saves use real IndexedDB and Yjs', async t => {
  let harness;
  let server;
  let tab;
  try {
    harness = createChromiumHarness({ tmpPrefix: 'affine-save-' });
    const dir = join(harness.workTmp, 'mobile-legacy');
    writeDefaultLegacyShell(dir, 'test', null);
    const assets = new Map([
      ['index.html', 'text/html'],
      ['app.js', 'text/javascript'],
      ['yjs.mjs', 'text/javascript'],
      ['idb-storage.js', 'text/javascript'],
    ]);
    server = createServer((req, res) => {
      const file = new URL(req.url, 'http://localhost').pathname
        .split('/')
        .at(-1);
      if (!assets.has(file)) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { 'Content-Type': assets.get(file) });
      res.end(readFileSync(join(dir, file)));
    });
    await new Promise((ok, fail) => {
      server.once('error', fail);
      server.listen(0, '127.0.0.1', ok);
    });
    const port = await harness.launchChromium({ args: ['--disable-gpu'] });
    const target = await openPageTarget(port);
    tab = await connectCdpTarget(target.webSocketDebuggerUrl);
    await tab.send('Page.navigate', {
      url: `http://127.0.0.1:${server.address().port}/mobile-legacy/index.html`,
    });
    await waitForCondition(tab.evalJs, 'window.__AFFINE_LEGACY_SHELL__?.ready');
    const saved = id =>
      tab.evalJs(`(${readSavedWorkspace})(${JSON.stringify(id)})`);
    const append = (wsId, id, text) =>
      tab.evalJs(
        `window.__AFFINE_LEGACY_SHELL__.appendParagraphEdit(...${JSON.stringify(['local:workspace:' + wsId, id, text])})`
      );
    const paragraphs = (wsId, id) =>
      tab.evalJs(
        `window.__AFFINE_LEGACY_SHELL__.recoveredDocs.find(d =>
        d.dbName === ${JSON.stringify('local:workspace:' + wsId)} &&
        d.docId === ${JSON.stringify(id)})?.paragraphs`
      );

    for (const [ws, second] of [
      ['same', 'a'],
      ['different', 'b'],
    ]) {
      await t.test(
        ws + ' document first saves on two connections',
        async () => {
          await tab.evalJs(`(${gateSaveConnections})(2)`);
          // Release stale standalone reads together. A write transaction never waits here.
          await tab.evalJs(`(() => {
            const original = IDBObjectStore.prototype.getAll;
            const name = ${JSON.stringify('local:workspace:' + ws)};
            const reads = [];
            const transaction = IDBDatabase.prototype.transaction;
            IDBDatabase.prototype.transaction = function (stores, mode, ...rest) {
              if (this.name === name && mode === 'readwrite') {
                IDBObjectStore.prototype.getAll = original;
                IDBDatabase.prototype.transaction = transaction;
              }
              return transaction.call(this, stores, mode, ...rest);
            };
            IDBObjectStore.prototype.getAll = function (...args) {
              const req = original.apply(this, args);
              if (this.transaction.db.name === name &&
                  this.transaction.mode === 'readonly' && this.name === 'updates') {
                req.addEventListener('success', event => {
                  event.stopImmediatePropagation();
                  reads.push(() => req.onsuccess(event));
                  if (reads.length === 2) {
                    IDBObjectStore.prototype.getAll = original;
                    reads.forEach(deliver => deliver());
                  }
                }, { once: true });
              }
              return req;
            };
          })()`);
          const saves = Promise.all([
            append(ws, 'a', 'one'),
            append(ws, second, 'two'),
          ]);
          await tab.evalJs('window.connectionsReady');
          await tab.evalJs('window.releaseConnections()');
          await saves;
          const state = await saved(ws);
          if (second === 'a') {
            assert.deepEqual((await paragraphs(ws, 'a')).sort(), [
              'one',
              'two',
            ]);
            assert.deepEqual(state.catalog, ['a']);
            assertSaveClocks(state, { a: 2, same: 1 });
          } else {
            assert.deepEqual(state.catalog.sort(), ['a', 'b']);
            assert.deepEqual(await paragraphs(ws, 'a'), ['one']);
            assert.deepEqual(await paragraphs(ws, 'b'), ['two']);
            assertSaveClocks(state, { a: 1, b: 1, different: 2 });
          }
        }
      );
    }

    await t.test('abort rolls back updates and clocks', async () => {
      await tab.evalJs(`(() => {
        const add = IDBObjectStore.prototype.add;
        IDBObjectStore.prototype.add = function (...args) {
          const req = add.apply(this, args);
          IDBObjectStore.prototype.add = add;
          req.addEventListener('success', () => this.transaction.abort());
          return req;
        };
      })()`);
      await assert.rejects(
        append('abort', 'a', 'discard'),
        /abort|write failed/i
      );
      const state = await saved('abort');
      assert.deepEqual(state.updates, []);
      assert.deepEqual(state.clocks, []);
    });

    await t.test(
      'repeat save preserves catalog metadata from a snapshot',
      async () => {
        await append('existing', 'page', 'first');
        await tab.evalJs(`(async () => {
        const Y = await import('/mobile-legacy/yjs.mjs');
        const db = await new Promise(ok => {
          const req = indexedDB.open('local:workspace:existing');
          req.onsuccess = () => ok(req.result);
        });
        try {
          const tx = db.transaction(['updates','snapshots','clocks'], 'readwrite');
          tx.objectStore('clocks').put({ docId: 'page', timestamp: new Date('2100-01-01') });
          const rows = tx.objectStore('updates').index('docId').getAll('existing');
          rows.onsuccess = () => {
            const doc = new Y.Doc();
            for (const row of rows.result) Y.applyUpdate(doc, row.bin);
            const meta = doc.getMap('meta');
            meta.set('foreign', 'kept');
            meta.get('pages').get(0).set('title', 'Original');
            tx.objectStore('snapshots').put({ docId: 'existing', bin: Y.encodeStateAsUpdate(doc) });
          };
          await new Promise((ok, fail) => { tx.oncomplete = ok; tx.onabort = () => fail(tx.error); });
        } finally { db.close(); }
      })()`);
        await append('existing', 'page', 'second');
        const state = await saved('existing');
        assert.deepEqual(await paragraphs('existing', 'page'), [
          'first',
          'second',
        ]);
        assert.deepEqual(state.catalog, ['page']);
        assert.equal(state.meta.pages[0].title, 'Original');
        assert.equal(state.meta.foreign, 'kept');
        assertSaveClocks(state, { existing: 1, page: 2 });
        assert.equal(
          new Map(state.clocks).get('page'),
          Date.UTC(2100, 0, 1) + 1
        );
      }
    );

    await t.test('workspace and page share one key', async () => {
      await append('root', 'root', 'body');
      assertSaveClocks(await saved('root'), { root: 1 });
    });
  } finally {
    await closeBrowserResources(harness, tab, server);
  }
});

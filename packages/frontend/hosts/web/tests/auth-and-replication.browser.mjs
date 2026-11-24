import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { test } from 'node:test';

import {
  verifyAuthAssets,
  verifyColdAuthRoutes,
} from '../scripts/auth-verification.mjs';
import {
  closeBrowserResources,
  createChromiumHarness,
  openPageTarget,
  SWIFTSHADER_OPTIONS,
} from '../scripts/chromium-harness.mjs';
import {
  connectCdpTarget,
  waitForCondition,
} from '../scripts/verify-canary-dual-shell-e2e.mjs';

const testPage = '<!doctype html><div id="embed-layer"></div>';
const mime = { js: 'text/javascript', html: 'text/html' };
const mockTurnstile = `
  window.turnstile = { render(_selector, options) {
    let cannotReadParent = false;
    try { void parent.document; } catch { cannotReadParent = true; }
    if (self.origin === location.origin && cannotReadParent) options.callback(options.sitekey);
  } };
  window.renderChallenge();
`;

await test('Web auth and replication across Chromium tabs', async t => {
  const server = createServer((req, res) => {
    const path = new URL(req.url, 'http://localhost').pathname;
    if (path === '/browser-test') {
      res.writeHead(200, { 'Content-Type': mime.html }).end(testPage);
      return;
    }
    if (path === '/turnstile/v0/api.js') {
      res.writeHead(200, { 'Content-Type': mime.js }).end(mockTurnstile);
      return;
    }
    let file = path.slice(1);
    if (['/', '/sign-in', '/oauth/login', '/magic-link'].includes(path))
      file = 'index.html';
    if (path === '/pkg/playground.js') {
      res
        .writeHead(200, { 'Content-Type': mime.js })
        .end('export default async () => ({})');
      return;
    }
    if (
      path === '/oauth/callback' ||
      path.startsWith('/open-app/') ||
      path === '/redirect-proxy'
    ) {
      file = 'auth-callback.html';
    }
    const type = mime[file.split('.').at(-1)];
    try {
      if (!type) throw new Error('Not a test asset');
      let body = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
      if (file === 'auth-callback.html') {
        body = body.replace(
          '<html lang="en">',
          '<html lang="en" data-shell="/">'
        );
      }
      if (
        file === 'auth-captcha-frame.html' &&
        req.headers.host.startsWith('localhost:')
      ) {
        body = body.replaceAll(
          'https://challenges.cloudflare.com',
          'http://' + req.headers.host
        );
      }
      res.writeHead(200, { 'Content-Type': type }).end(body);
    } catch {
      res.writeHead(404).end();
    }
  });
  const harness = createChromiumHarness({ tmpPrefix: 'affine-auth-locks-' });
  const tabs = [];
  try {
    await new Promise((resolve, reject) => {
      server.once('error', reject);
      server.listen(0, '127.0.0.1', resolve);
    });
    const base = 'http://127.0.0.1:' + server.address().port;
    const port = await harness.launchChromium(SWIFTSHADER_OPTIONS);
    const openTab = async (path = '/browser-test') => {
      const target = await openPageTarget(port, base + path);
      const tab = await connectCdpTarget(target.webSocketDebuggerUrl);
      tabs.push(tab);
      await waitForCondition(
        tab.evalJs,
        `location.origin === ${JSON.stringify(base)}`
      );
      return tab;
    };
    // External tabs can reject script-initiated close requests.
    const openExternalCallback = async (path, setup = '') => {
      const tab = await openTab();
      await tab.send('Page.addScriptToEvaluateOnNewDocument', {
        source: 'window.close = () => {}; ' + setup,
      });
      await tab.send('Page.navigate', { url: base + path });
      return tab;
    };
    const a = await openTab();
    const b = await openTab();

    await t.test(
      'cold auth routes clean the URL and preserve one-use intents across reload',
      async () => {
        await verifyAuthAssets(base);
        await verifyColdAuthRoutes(a, base, waitForCondition);
        await a.send('Page.navigate', { url: base + '/browser-test' });
        await waitForCondition(
          a.evalJs,
          'location.pathname === "/browser-test"'
        );
      }
    );

    await t.test(
      'OAuth popup delivers its callback to the opener without reloading it',
      async () => {
        await a.evalJs(`(async () => {
          const { createAuthIntentBridge } = await import('/src/auth-intent.js');
          window.stopListening = createAuthIntentBridge(window).listen(
            hint => hint.kind === 'oauth' && hint.state === 'expected',
            row => { window.popupResult = [row.kind, row.code, row.provider, location.pathname]; }
          );
        })()`);
        const { result, exceptionDetails } = await a.send('Runtime.evaluate', {
          expression:
            "Boolean(window.authPopup = open('/oauth/callback?code=one-use&state=expected&provider=Google', 'oauth'))",
          userGesture: true,
          returnByValue: true,
        });
        assert.equal(exceptionDetails, undefined);
        assert.equal(result.value, true);
        await waitForCondition(a.evalJs, 'window.popupResult');
        assert.deepEqual(await a.evalJs('window.popupResult'), [
          'oauth',
          'one-use',
          'Google',
          '/browser-test',
        ]);
        await waitForCondition(a.evalJs, 'window.authPopup.closed');
        await a.evalJs('window.stopListening()');
      }
    );

    await t.test(
      'a browser callback reaches the waiting tab while a BroadcastChannel observer gets ciphertext',
      async () => {
        await a.evalJs(`(async () => {
        const { createAuthIntentBridge } = await import('/src/auth-intent.js');
        const bridge = createAuthIntentBridge(window);
        await bridge.registerFlow({ kind: 'oauth', state: 'other-tab' });
        window.stopListening = bridge.listen(
          hint => hint.state === 'other-tab',
          payload => { window.broadcastResult = payload; }
        );
      })()`);
        await b.evalJs(`(() => {
          window.observedBroadcasts = [];
          window.observer = new BroadcastChannel('affine:auth-callback');
          window.observer.onmessage = ({ data }) => window.observedBroadcasts.push(data);
        })()`);
        const callbackTab = await openExternalCallback(
          '/oauth/callback?code=one-time-code&token=one-time-token&state=other-tab#remove'
        );
        await waitForCondition(a.evalJs, 'window.broadcastResult');
        assert.deepEqual(
          await a.evalJs(
            '[window.broadcastResult.code, window.broadcastResult.token]'
          ),
          ['one-time-code', 'one-time-token']
        );
        await waitForCondition(
          b.evalJs,
          'window.observedBroadcasts.some(frame => frame.type === "callback")'
        );
        const observed = await b.evalJs(`({
          frames: JSON.stringify(window.observedBroadcasts),
          callbacks: window.observedBroadcasts.filter(frame => frame.type === 'callback').map(frame => ({
            keys: Object.keys(frame).sort(),
            bytes: frame.ciphertext.byteLength,
          })),
        })`);
        assert.doesNotMatch(
          observed.frames,
          /one-time-code|one-time-token|"payload"/
        );
        assert.equal(observed.callbacks.length, 1);
        assert.deepEqual(observed.callbacks[0].keys, [
          'ciphertext',
          'epk',
          'id',
          'iv',
          'receiver',
          'type',
        ]);
        assert.ok(observed.callbacks[0].bytes > 16);
        await b.evalJs('window.observer.close()');
        await waitForCondition(
          callbackTab.evalJs,
          'location.pathname === "/" && Boolean(window.__AFFINE_WEB_AUTH__)'
        );
        assert.equal(
          await callbackTab.evalJs('window.__AFFINE_WEB_AUTH__.takeIntent()'),
          null
        );
        await a.evalJs('window.stopListening()');
      }
    );

    await t.test(
      'redirect-proxy handlers consume one workspace intent before or after the wait limit',
      async () => {
        const counts = [];
        const redirectUri = '/workspace/demo/doc-1';
        for (const outcome of [
          'throw',
          'slow',
          'immediate',
          'over-limit-success',
          'over-limit-throw',
        ]) {
          const overLimit = outcome.startsWith('over-limit');
          const throws = outcome.endsWith('throw');
          await a.evalJs(`(async () => {
            const { createAuthIntentBridge } = await import('/src/auth-intent.js');
            const bridge = createAuthIntentBridge(window);
            const hint = { kind: 'redirect-proxy' };
            const cancel = await bridge.registerFlow(hint);
            const gate = Promise.withResolvers();
            const realNow = Date.now;
            const realSetInterval = window.setInterval;
            if (${overLimit}) {
              let offset = 0;
              let renewLease;
              Date.now = () => realNow() + offset;
              window.setInterval = (fn, ms, ...args) => {
                if (ms === 30000) renewLease = fn;
                return realSetInterval(fn, ms, ...args);
              };
              window.advanceCallbackClock = milliseconds => {
                offset += milliseconds;
                renewLease?.();
              };
            }
            window.releaseCallback = gate.resolve;
            window.callbackEntered = false;
            window.workspaceIntents = [];
            const stop = bridge.listen(
              offer => offer.kind === hint.kind,
              async payload => {
                window.callbackEntered = payload.callbackId;
                const outcome = ${JSON.stringify(outcome)};
                if (outcome === 'slow') {
                  await Promise.all([
                    gate.promise,
                    new Promise(resolve => setTimeout(resolve, 1100)),
                  ]);
                }
                if (${overLimit} || ${throws}) await gate.promise;
                if (${throws}) throw new Error('The callback failed');
                window.workspaceIntents.push(payload.redirectUri);
              }
            );
            window.stopListening = () => {
              stop();
              cancel();
              Date.now = realNow;
              window.setInterval = realSetInterval;
            };
          })()`);
          try {
            const sender = await openExternalCallback(
              '/redirect-proxy?redirect_uri=' +
                encodeURIComponent(redirectUri) +
                '#remove',
              `const timeout = window.setTimeout.bind(window);
              const realNow = Date.now;
              Date.now = () => realNow() + (window.callbackClockOffset ?? 0);
              window.setTimeout = (fn, ms, ...args) => timeout(() => {
                fn(...args);
                if (ms === 750) window.offerTimedOut = true;
              }, ms);`
            );
            const id = await waitForCondition(
              a.evalJs,
              'window.callbackEntered'
            );
            const receiptKey = JSON.stringify('affine:auth-receipt:' + id);
            if (outcome !== 'immediate') {
              await waitForCondition(
                sender.evalJs,
                'window.offerTimedOut === true'
              );
              assert.deepEqual(
                await sender.evalJs(
                  '[location.pathname, sessionStorage.getItem("affine:auth-intent")]'
                ),
                ['/redirect-proxy', null]
              );
              if (overLimit) {
                await a.evalJs(
                  'window.advanceCallbackClock(30000); window.advanceCallbackClock(30000)'
                );
                await sender.evalJs('window.callbackClockOffset = 60750');
              } else {
                await a.evalJs('window.releaseCallback()');
              }
            }
            await waitForCondition(
              sender.evalJs,
              'location.pathname === "/" && !location.search && !location.hash && Boolean(window.__AFFINE_WEB_AUTH__)'
            );
            if (overLimit) {
              const stored = await sender.evalJs(
                'sessionStorage.getItem("affine:auth-intent")'
              );
              assert.equal(JSON.parse(stored).payload.callbackId, id);
              assert.equal(
                await sender.evalJs('window.__AFFINE_WEB_AUTH__.takeIntent()'),
                null
              );
              await sender.send('Page.reload', {});
              await waitForCondition(
                sender.evalJs,
                'Boolean(window.__AFFINE_WEB_AUTH__ && performance.getEntriesByType("navigation")[0]?.type === "reload")'
              );
              assert.equal(
                await sender.evalJs('window.__AFFINE_WEB_AUTH__.takeIntent()'),
                null
              );
              assert.equal(
                await sender.evalJs(
                  'sessionStorage.getItem("affine:auth-intent")'
                ),
                stored
              );
              await a.evalJs(
                'window.advanceCallbackClock(1000); window.releaseCallback()'
              );
              await waitForCondition(
                sender.evalJs,
                throws
                  ? `localStorage.getItem(${receiptKey}) === null`
                  : `JSON.parse(localStorage.getItem(${receiptKey}))?.state === "done"`
              );
            }
            const intents = await a.evalJs('window.workspaceIntents');
            const local = await sender.evalJs(
              'window.__AFFINE_WEB_AUTH__.takeIntent()'
            );
            assert.equal(Boolean(local), throws, outcome);
            if (local) {
              assert.equal(local.kind, 'redirect-proxy');
              intents.push(local.redirectUri);
            }
            assert.equal(
              await sender.evalJs('window.__AFFINE_WEB_AUTH__.takeIntent()'),
              null
            );
            assert.equal(
              await sender.evalJs(
                'sessionStorage.getItem("affine:auth-intent")'
              ),
              null
            );
            assert.deepEqual(intents, [redirectUri], outcome);
            counts.push(intents.length);
          } finally {
            await a.evalJs('window.releaseCallback(); window.stopListening()');
          }
        }
        assert.deepEqual(counts, [1, 1, 1, 1, 1]);
      }
    );

    await t.test(
      'magic links reach only the waiting tab for the normalized email',
      async () => {
        for (const [tab, account] of [
          [a, 'alice@example.com'],
          [b, 'bob@example.com'],
        ]) {
          await tab.evalJs(`(async () => {
          const { createAuthIntentBridge } = await import('/src/auth-intent.js');
          window.magicHints = [];
          window.magicTokens = [];
          const bridge = createAuthIntentBridge(window);
          await bridge.registerFlow({ kind: 'magic-link', email: ${JSON.stringify(account)} });
          window.stopListening = bridge.listen(
            hint => {
              window.magicHints.push(hint);
              return hint.kind === 'magic-link' && hint.email === ${JSON.stringify(account)};
            },
            payload => window.magicTokens.push(payload.token)
          );
        })()`);
        }
        try {
          await openExternalCallback(
            '/magic-link?email=%20BOB%40example.com%20&token=bob-token'
          );
          await waitForCondition(b.evalJs, 'window.magicTokens.length === 1');
          await openExternalCallback(
            '/magic-link?email=Alice%40example.com&token=alice-token'
          );
          await waitForCondition(a.evalJs, 'window.magicTokens.length === 1');
          for (const [tab, token] of [
            [a, 'alice-token'],
            [b, 'bob-token'],
          ]) {
            await waitForCondition(
              tab.evalJs,
              'window.magicHints.length === 2'
            );
            assert.deepEqual(await tab.evalJs('window.magicTokens'), [token]);
            assert.deepEqual(
              await tab.evalJs(
                'window.magicHints.map(hint => [hint.state, hint.email]).sort()'
              ),
              [
                [null, 'alice@example.com'],
                [null, 'bob@example.com'],
              ]
            );
          }
        } finally {
          await Promise.all([
            a.evalJs('window.stopListening()'),
            b.evalJs('window.stopListening()'),
          ]);
        }
      }
    );

    await t.test(
      'Chromium isolates the CAPTCHA frame and removes it after the challenge',
      async () => {
        assert.equal(
          await a.evalJs(
            "document.getElementById('embed-layer').children.length"
          ),
          0
        );
        await a.evalJs(`(async () => {
          const { mountTurnstile } = await import('/src/auth-host.js');
          mountTurnstile({
            sitekey: 'fixture-key',
            frameOrigin: ${JSON.stringify('http://localhost:' + server.address().port)},
            onToken: token => { window.captchaResult = token; },
          });
        })()`);
        await waitForCondition(a.evalJs, 'window.captchaResult');
        assert.equal(await a.evalJs('window.captchaResult'), 'fixture-key');
        assert.equal(
          await a.evalJs(
            "document.getElementById('embed-layer').children.length"
          ),
          0
        );
      }
    );

    await t.test(
      'the real Web Lock has zero overlap during a 150 ms blocked handoff',
      async () => {
        const install = `(async () => {
        const { createReplicatorLease } = await import('/src/idb-storage.js');
        window.events = [];
        window.lease = createReplicatorLease({
          dbName: 'blocked-handoff',
          onLeadershipChange(active) {
            window.events.push({ active, at: performance.timeOrigin + performance.now() });
          },
        });
      })()`;
        await a.evalJs(install);
        await waitForCondition(a.evalJs, 'window.lease.canReplicateWrites()');
        await b.evalJs(install);
        assert.equal(
          await b.evalJs('window.lease.canReplicateWrites()'),
          false
        );

        const stall = await a.evalJs(`(() => {
        const start = performance.now();
        while (performance.now() - start < 150) { /* Keep this task on the main thread. */ }
        const beforeRelease = window.lease.canReplicateWrites();
        window.lease.release();
        return { beforeRelease, afterRelease: window.lease.canReplicateWrites(), elapsed: performance.now() - start };
      })()`);
        assert.equal(stall.beforeRelease, true);
        assert.equal(stall.afterRelease, false);
        assert.ok(stall.elapsed >= 150);
        await waitForCondition(b.evalJs, 'window.lease.canReplicateWrites()');
        const [left, right] = await Promise.all([
          a.evalJs('window.events'),
          b.evalJs('window.events'),
        ]);
        assert.deepEqual(
          left.map(row => row.active),
          [true, false]
        );
        assert.deepEqual(
          right.map(row => row.active),
          [true]
        );
        const overlap = Math.max(0, left[1].at - right[0].at);
        assert.equal(
          overlap,
          0,
          'replication leadership overlap in milliseconds'
        );
        await b.evalJs('window.lease.release()');
      }
    );

    await t.test(
      'without Web Locks each tab writes locally and sees the other tab change without any cloud write grant',
      async () => {
        const install = `(async () => {
        Object.defineProperty(navigator, 'locks', { value: undefined, configurable: true });
        const { createIdbWorkspaceStorage, createReplicatorLease } = await import('/src/idb-storage.js');
        window.store = createIdbWorkspaceStorage({ flavour: 'local', type: 'workspace', id: 'readonly-replication' });
        await window.store.open();
        window.cloudWrites = 0;
        window.lease = createReplicatorLease({
          dbName: window.store.dbName,
          onLeadershipChange(active) { if (active) window.cloudWrites++; },
        });
        window.changes = [];
        window.store.subscribeChanges(change => window.changes.push(...change.docsUpdated));
      })()`;
        await Promise.all([a.evalJs(install), b.evalJs(install)]);
        await Promise.all([
          a.evalJs(
            "window.store.writeDocOpsNow([{ docId: 'a', bin: Uint8Array.of(1) }])"
          ),
          b.evalJs(
            "window.store.writeDocOpsNow([{ docId: 'b', bin: Uint8Array.of(2) }])"
          ),
        ]);
        await Promise.all([
          waitForCondition(a.evalJs, 'window.changes.includes("b")'),
          waitForCondition(b.evalJs, 'window.changes.includes("a")'),
        ]);
        for (const [tab, doc, byte] of [
          [a, 'b', 2],
          [b, 'a', 1],
        ]) {
          const result = await tab.evalJs(`(async () => ({
          mode: window.lease.mode,
          canWrite: window.lease.canReplicateWrites(),
          isLeader: window.lease.isLeader(),
          writes: window.cloudWrites,
          frames: (await window.store.getDocRaw('${doc}')).updates.map(frame => [...frame]),
        }))()`);
          assert.deepEqual(result, {
            mode: 'readonly',
            canWrite: false,
            isLeader: false,
            writes: 0,
            frames: [[byte]],
          });
          await tab.evalJs('window.store.close()');
        }
      }
    );

    await t.test(
      'vault IDB supports re-login and rejects stale generations, revisions, and epochs',
      async () => {
        const setup = `(async () => {
        const { createWebCredentialVault } = await import('/src/cloud-transport.js');
        delete navigator.locks;
        window.vault = createWebCredentialVault();
        window.scope = { origin: location.origin, userId: 'alice@example.com' };
        window.remove = (expected, revision) => window.vault.remove(window.scope, expected, revision)
          .then(() => 'ok', error => [error.name, error.current]);
        window.save = (expected, generation, epoch = 'epoch', fields = {}, revision) => window.vault.compareAndSwap(expected, {
          scope: window.scope, generation, sessionEpoch: epoch, session: {},
          credential: { kind: 'cookie' }, pendingRefresh: { attemptId: 'retry' }, sessionExpired: generation === 2,
          ...fields,
        }, revision).then(() => 'ok', error => [error.name, error.current]);
      })()`;
        await Promise.all([a.evalJs(setup), b.evalJs(setup)]);
        assert.equal(await a.evalJs('window.save(null, 1)'), 'ok');
        await b.evalJs('window.vault.load(window.scope)');
        const writes = await Promise.all([
          a.evalJs('window.save(1, 2)'),
          b.evalJs('window.save(1, 2)'),
        ]);
        assert.equal(writes.filter(value => value === 'ok').length, 1);
        assert.deepEqual(writes.find(Array.isArray), ['GenerationConflict', 2]);
        assert.equal(
          await b.evalJs(
            '(async () => (await window.vault.load(window.scope)).pendingRefresh.attemptId)()'
          ),
          'retry'
        );
        assert.equal(
          await b.evalJs(
            '(async () => (await window.vault.load(window.scope)).sessionExpired)()'
          ),
          true
        );
        await a.evalJs('window.vault.remove(window.scope, 2)');
        assert.equal(await b.evalJs('window.vault.load(window.scope)'), null);
        const [relogin, stale] = await Promise.all([
          a.evalJs("window.save(null, 1, 'new-epoch')"),
          b.evalJs('window.save(2, 3)'),
        ]);
        assert.equal(relogin, 'ok');
        assert.equal(stale[0], 'GenerationConflict');
        assert.ok([null, 1].includes(stale[1]));
        assert.equal(
          await b.evalJs(
            '(async () => (await window.vault.load(window.scope)).sessionEpoch)()'
          ),
          'new-epoch'
        );
        const old = await b.evalJs('window.vault.load(window.scope)');
        assert.equal(old.generation, 1);
        assert.equal(old.sessionEpoch, 'new-epoch');
        await a.evalJs('window.vault.remove(window.scope, 1)');
        assert.equal(
          await a.evalJs("window.save(null, 1, 'third-epoch')"),
          'ok'
        );
        assert.deepEqual(await b.evalJs("window.save(1, 2, 'new-epoch')"), [
          'GenerationConflict',
          1,
        ]);
        assert.equal(await a.evalJs("window.save(1, 2, 'third-epoch')"), 'ok');
        for (const tab of [a, b]) {
          await tab.evalJs(
            "window.scope = { origin: location.origin, userId: 'bob@example.com' }; true"
          );
        }
        assert.equal(await a.evalJs('window.save(null, 1, 1)'), 'ok');
        const snapshots = await Promise.all([
          a.evalJs('window.vault.load(window.scope)'),
          b.evalJs('window.vault.load(window.scope)'),
        ]);
        assert.deepEqual(
          snapshots.map(record => [record.generation, record.sessionEpoch]),
          [
            [1, 1],
            [1, 1],
          ]
        );
        assert.equal(await a.evalJs('window.remove(1)'), 'ok');
        assert.equal(await a.evalJs('window.save(null, 1, 1)'), 'ok');
        assert.deepEqual(await b.evalJs('window.remove(1)'), [
          'GenerationConflict',
          1,
        ]);
        assert.deepEqual(await b.evalJs('window.save(1, 2, 1)'), [
          'GenerationConflict',
          1,
        ]);
        assert.equal(await a.evalJs('window.save(1, 2, 1)'), 'ok');
        assert.equal(await a.evalJs('window.remove(2)'), 'ok');

        assert.equal(await a.evalJs('window.save(null, 1, 1)'), 'ok');
        assert.equal(await a.evalJs('window.save(1, 2, 1)'), 'ok');
        assert.equal(
          await a.evalJs(
            'window.save(2, 3, 2, { pendingRefresh: null, sessionExpired: false })'
          ),
          'ok'
        );
        const replacement = await b.evalJs('window.vault.load(window.scope)');
        assert.deepEqual(
          [
            replacement.generation,
            replacement.sessionEpoch,
            replacement.sessionExpired,
          ],
          [3, 2, false]
        );
        assert.deepEqual(await b.evalJs('window.save(3, 4, 1)'), [
          'GenerationConflict',
          3,
        ]);
        assert.equal(await a.evalJs('window.save(3, 4, 2)'), 'ok');
      }
    );
    await t.test(
      'a vault revision belongs to the loaded snapshot after the same tab reads a new login',
      async () => {
        const conflict = ['GenerationConflict', 1];
        for (const op of ['save', 'remove']) {
          const userId = op + '@example.com';
          for (const tab of [a, b]) {
            await tab.evalJs(
              `window.scope = { origin: location.origin, userId: ${JSON.stringify(userId)} }; true`
            );
          }
          assert.equal(await a.evalJs('window.save(null, 1)'), 'ok');
          assert.equal(
            await b.evalJs(`(async () => {
            const { getVaultRevision } = await import('/src/cloud-transport.js');
            window.firstSnapshot = await window.vault.load(window.scope);
            return getVaultRevision(window.firstSnapshot);
          })()`),
            1
          );
          assert.equal(await a.evalJs('window.remove(1)'), 'ok');
          assert.equal(await a.evalJs('window.save(null, 1)'), 'ok');
          assert.equal(
            await b.evalJs(`(async () => {
            const { getVaultRevision } = await import('/src/cloud-transport.js');
            window.secondSnapshot = await window.vault.load(window.scope);
            return getVaultRevision(window.secondSnapshot);
          })()`),
            3
          );
          for (const argument of ['', ', window.firstSnapshot']) {
            assert.deepEqual(
              await b.evalJs(`window.save(1, 2, 'epoch', {}${argument})`),
              conflict
            );
            assert.deepEqual(
              await b.evalJs(`window.remove(1${argument})`),
              conflict
            );
          }
          assert.equal(
            await b.evalJs(
              op === 'save'
                ? "window.save(1, 2, 'epoch', {}, window.secondSnapshot)"
                : 'window.remove(1, window.secondSnapshot)'
            ),
            'ok'
          );
          const current = await a.evalJs('window.vault.load(window.scope)');
          assert.equal(current?.generation ?? null, op === 'save' ? 2 : null);
        }
      }
    );
  } finally {
    for (const tab of tabs) tab.close();
    await closeBrowserResources(harness, null, server);
  }
});

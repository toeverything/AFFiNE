// @ts-check

/**
 * Legacy shell workspace readiness and IndexedDB persistence verifier.
 *
 * DOM selectors in this module are bound to the frozen legacy shell version
 * `@affine/mobile 0.27.5`:
 *   - Editor container: `[data-affine-editor-container][data-testid="editor-<docId>"]`
 *   - Mounted BlockSuite host inside container: `editor-host`
 *   - IndexedDB workspace database: `local:workspace:<wsId>` (`snapshots`, `updates`)
 */

import assert from 'node:assert/strict';

/** @type {Promise<any> | null} */
let defaultYjsPromise = null;

/**
 * Loads `yjs` on demand so static module imports (for example from Node unit
 * tests running without `node_modules`) never fail at load time.
 *
 * @param {string} [yjsModuleUrl]
 * @returns {Promise<any>}
 */
async function loadYjs(yjsModuleUrl) {
  if (yjsModuleUrl) {
    return import(yjsModuleUrl);
  }
  defaultYjsPromise ??= import('yjs');
  return defaultYjsPromise;
}

const RESERVED_DOC_SEGMENTS = new Set([
  'home',
  'all',
  'trash',
  'shared',
  'journals',
  'collections',
  'tags',
  'settings',
  'search',
  'collection',
  'tag',
  '404',
  'workspace',
  'sign-in',
  'magic-link',
  'oauth',
  'redirect-proxy',
  'open-app',
  'auth-callback.html',
  'auth-captcha-frame.html',
]);

/**
 * Validates that a workspace or document ID segment is non-empty and not a
 * reserved route word or path traversal token.
 *
 * @param {unknown} value
 * @returns {value is string}
 */
export function isValidLegacyDocId(value) {
  if (typeof value !== 'string') return false;
  const trimmed = value.trim();
  if (!trimmed || trimmed !== value) return false;
  if (trimmed === '.' || trimmed === '..' || trimmed.includes('/'))
    return false;
  return !RESERVED_DOC_SEGMENTS.has(trimmed.toLowerCase());
}

/**
 * Parses a legacy shell pathname into a workspace route descriptor.
 *
 * @param {string} pathname
 * @returns {{ kind: 'doc', wsId: string, docId: string } | { kind: 'home', wsId: string } | { kind: 'other', pathname: string }}
 */
export function parseLegacyWorkspaceRoute(pathname) {
  const match = /^\/workspace\/([^/]+)\/([^/]+)\/?$/.exec(pathname);
  if (!match) {
    return { kind: 'other', pathname };
  }
  let wsId;
  let segment;
  try {
    wsId = decodeURIComponent(match[1]);
    segment = decodeURIComponent(match[2]);
  } catch {
    return { kind: 'other', pathname };
  }
  if (!wsId || wsId === '.' || wsId === '..' || wsId.includes('/')) {
    return { kind: 'other', pathname };
  }
  if (segment === 'home') {
    return { kind: 'home', wsId };
  }
  if (!isValidLegacyDocId(segment)) {
    return { kind: 'other', pathname };
  }
  return { kind: 'doc', wsId, docId: segment };
}

/**
 * Runs inside the browser page to read `snapshots` and `updates` for the given
 * `docIds` from an already-existing `local:workspace:<wsId>` database.
 *
 * Rows must match the `@affine/nbstore` IndexedDB schema: `snapshots` rows
 * carry a non-empty `Uint8Array` `bin`, `updates` rows carry a non-empty
 * `Uint8Array` `bin` and a `Date` `createdAt`, and `updates` has a `docId`
 * index. Any other shape is reported as an error.
 *
 * Single no-create mechanism: `onupgradeneeded` aborts its transaction
 * immediately so a missing database is never created. No `indexedDB.databases()`
 * pre-check is performed.
 *
 * @param {string} wsId
 * @param {string[]} docIds
 */
function readExistingWorkspaceRecordsInPage(wsId, docIds) {
  const dbName = 'local:workspace:' + wsId;

  const isBin = value => value instanceof Uint8Array && value.length > 0;

  const toBase64 = bytes => {
    let binary = '';
    const chunkSize = 0x8000;
    for (let i = 0; i < bytes.length; i += chunkSize) {
      binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
    }
    return btoa(binary);
  };

  const requestToPromise = req =>
    new Promise((resolve, reject) => {
      req.onsuccess = () => resolve(req.result);
      req.onerror = () =>
        reject(req.error || new Error('IndexedDB request failed'));
    });

  return new Promise((resolve, reject) => {
    let abortedMissing = false;
    const openReq = indexedDB.open(dbName);
    openReq.onupgradeneeded = event => {
      abortedMissing = true;
      event.target.transaction.abort();
    };
    openReq.onblocked = () => {
      reject(new Error(`IndexedDB open blocked: ${dbName}`));
    };
    openReq.onerror = () => {
      if (abortedMissing) {
        resolve({
          exists: false,
          dbName,
          error: `IndexedDB database does not exist: ${dbName}`,
        });
        return;
      }
      reject(openReq.error || new Error(`Failed to open IndexedDB: ${dbName}`));
    };
    openReq.onsuccess = async () => {
      const db = openReq.result;
      const fail = error => resolve({ exists: true, dbName, error });
      try {
        const names = db.objectStoreNames;
        if (!names.contains('snapshots') || !names.contains('updates')) {
          fail(
            `IndexedDB database ${dbName} is missing snapshots or updates object store`
          );
          return;
        }
        const tx = db.transaction(['snapshots', 'updates'], 'readonly');
        const snapshotsStore = tx.objectStore('snapshots');
        const updatesStore = tx.objectStore('updates');
        if (!updatesStore.indexNames.contains('docId')) {
          fail(
            `IndexedDB database ${dbName} is missing the updates.docId index`
          );
          return;
        }
        const updatesIndex = updatesStore.index('docId');

        const perDoc = await Promise.all(
          docIds.map(async id => {
            const [snapshotRow, updateRows] = await Promise.all([
              requestToPromise(snapshotsStore.get(id)),
              requestToPromise(updatesIndex.getAll(id)),
            ]);
            return { id, snapshotRow, updateRows };
          })
        );

        /** @type {Record<string, { snapshots: string[], updates: string[] }>} */
        const docs = {};
        for (const { id, snapshotRow, updateRows } of perDoc) {
          const entry = { snapshots: [], updates: [] };
          if (snapshotRow) {
            if (!isBin(snapshotRow.bin)) {
              fail(
                `${dbName} snapshots row "${id}" has no non-empty Uint8Array bin`
              );
              return;
            }
            entry.snapshots.push(toBase64(snapshotRow.bin));
          }
          for (const row of updateRows) {
            if (!isBin(row.bin) || !(row.createdAt instanceof Date)) {
              fail(
                `${dbName} updates row of "${id}" needs a non-empty Uint8Array bin and a Date createdAt`
              );
              return;
            }
            entry.updates.push(toBase64(row.bin));
          }
          docs[id] = entry;
        }

        resolve({
          exists: true,
          dbName,
          docs,
        });
      } catch (err) {
        reject(err);
      } finally {
        db.close();
      }
    };
  });
}

/**
 * Merges `snapshots` followed by `updates` in `createdAt` order into a fresh
 * `Y.Doc`.
 *
 * @param {any} Y
 * @param {{ snapshots: string[], updates: string[] } | undefined} record
 * @returns {{ doc: any, payloadCount: number }}
 */
function mergeYjsRecord(Y, record) {
  const doc = new Y.Doc();
  let payloadCount = 0;
  if (!record) return { doc, payloadCount };
  for (const snap of record.snapshots) {
    Y.applyUpdate(doc, Buffer.from(snap, 'base64'));
    payloadCount += 1;
  }
  for (const upd of record.updates) {
    Y.applyUpdate(doc, Buffer.from(upd, 'base64'));
    payloadCount += 1;
  }
  return { doc, payloadCount };
}

/**
 * Extracts valid document IDs from a root workspace Y.Doc's `meta.pages`.
 *
 * @param {any} rootDoc
 * @returns {string[]}
 */
export function extractCatalogDocIds(rootDoc) {
  const meta = rootDoc.getMap('meta').toJSON();
  const pages = Array.isArray(meta?.pages) ? meta.pages : [];
  /** @type {string[]} */
  const ids = [];
  for (const page of pages) {
    if (page && isValidLegacyDocId(page.id)) {
      ids.push(page.id);
    }
  }
  return ids;
}

/**
 * Verifies semantic Yjs persistence for `<wsId>` (root catalog) and `<docId>`
 * (page document containing `sys:flavour === "affine:page"`).
 *
 * @param {any} tab
 * @param {string} wsId
 * @param {string} docId
 * @param {{ yjsModuleUrl?: string }} [options]
 * @returns {Promise<{ ok: true, catalogDocIds: string[] } | { ok: false, reason: string }>}
 */
export async function inspectLegacyWorkspacePersistence(
  tab,
  wsId,
  docId,
  options = {}
) {
  const Y = await loadYjs(options.yjsModuleUrl);
  const raw = await tab.evalJs(
    `(${readExistingWorkspaceRecordsInPage})(${JSON.stringify(wsId)}, ${JSON.stringify([wsId, docId])})`
  );
  if (!raw || raw.error) {
    return {
      ok: false,
      reason: raw?.error || `Failed to read local:workspace:${wsId}`,
    };
  }

  const rootMerged = mergeYjsRecord(Y, raw.docs?.[wsId]);
  if (rootMerged.payloadCount === 0) {
    return {
      ok: false,
      reason: `IndexedDB local:workspace:${wsId} has no Yjs records for root document "${wsId}"`,
    };
  }
  const catalogDocIds = extractCatalogDocIds(rootMerged.doc);
  if (!catalogDocIds.includes(docId)) {
    return {
      ok: false,
      reason: `Root document "${wsId}" meta.pages does not contain "${docId}" (found: [${catalogDocIds.join(', ')}])`,
    };
  }

  const pageMerged = mergeYjsRecord(Y, raw.docs?.[docId]);
  if (pageMerged.payloadCount === 0) {
    return {
      ok: false,
      reason: `IndexedDB local:workspace:${wsId} has no Yjs records for page document "${docId}"`,
    };
  }
  const blocks = pageMerged.doc.getMap('blocks').toJSON();
  const hasAffinePage =
    blocks &&
    typeof blocks === 'object' &&
    Object.values(blocks).some(
      block =>
        block &&
        typeof block === 'object' &&
        block['sys:flavour'] === 'affine:page'
    );
  if (!hasAffinePage) {
    return {
      ok: false,
      reason: `Page document "${docId}" in local:workspace:${wsId} has no block with sys:flavour === "affine:page"`,
    };
  }

  return { ok: true, catalogDocIds };
}

/**
 * Counts `local:workspace:*` IndexedDB databases in the current origin.
 * Used only for the same-origin reopen count invariant (never as an open pre-check).
 *
 * @param {any} tab
 * @returns {Promise<string[]>}
 */
export async function listLegacyWorkspaceDatabases(tab) {
  const names = await tab.evalJs(`(async () => {
    const dbs = await indexedDB.databases();
    return dbs
      .map(entry => entry && entry.name)
      .filter(name => typeof name === 'string' && name.startsWith('local:workspace:'))
      .sort();
  })()`);
  return Array.isArray(names) ? names : [];
}

/**
 * Runs inside the page and synchronously reports whether the live page shows
 * the expected legacy shell state:
 *   - A valid `/workspace/<wsId>/<docId>` route renders visible
 *     `[data-affine-editor-container][data-testid="editor-<docId>"]` containing
 *     `editor-host`, carries the `affine_shell=legacy` cookie when required,
 *     and exposes no synthetic `__AFFINE_LEGACY_SHELL__`, or
 *   - (When `allowHome` is true) the route is `/workspace/<wsId>/home`.
 * Both states require `document.readyState === 'complete'`.
 *
 * @param {typeof parseLegacyWorkspaceRoute} parseRoute
 * @param {{ allowHome: boolean, wsId: string | null, docId: string | null, requireLegacyCookie: boolean }} expected
 */
function inspectLegacyPageInPage(parseRoute, expected) {
  function isVisible(el) {
    if (!el) return false;
    const rects = Array.from(el.getClientRects());
    if (!rects.some(r => r.width > 0 && r.height > 0)) return false;
    if (typeof el.checkVisibility === 'function') {
      return el.checkVisibility({
        visibilityProperty: true,
        opacityProperty: true,
      });
    }
    return true;
  }

  const pathname = window.location.pathname;
  const route = parseRoute(pathname);
  if (document.readyState !== 'complete') {
    return {
      ready: false,
      diagnostic: `document.readyState=${document.readyState} on "${pathname}"`,
    };
  }
  if (route.kind === 'home') {
    if (
      expected.allowHome &&
      (!expected.wsId || route.wsId === expected.wsId)
    ) {
      return { ready: true, kind: 'home', wsId: route.wsId, pathname };
    }
    return {
      ready: false,
      diagnostic: `Legacy shell is on "${pathname}" instead of a document route`,
    };
  }
  if (route.kind !== 'doc') {
    return {
      ready: false,
      diagnostic: `Legacy shell route "${pathname}" is not a valid /workspace/<wsId>/<docId> path`,
    };
  }
  if (expected.wsId && route.wsId !== expected.wsId) {
    return {
      ready: false,
      diagnostic: `Legacy shell workspace "${route.wsId}" does not match expected "${expected.wsId}"`,
    };
  }
  if (expected.docId && route.docId !== expected.docId) {
    return {
      ready: false,
      diagnostic: `Legacy shell doc "${route.docId}" does not match expected "${expected.docId}"`,
    };
  }
  const selector =
    '[data-affine-editor-container][data-testid="editor-' +
    CSS.escape(route.docId) +
    '"]';
  const container = document.querySelector(selector);
  if (!container || !isVisible(container)) {
    return {
      ready: false,
      diagnostic: `Missing visible ${selector} on "${pathname}"`,
    };
  }
  if (!container.querySelector('editor-host')) {
    return {
      ready: false,
      diagnostic: `Missing editor-host inside ${selector} on "${pathname}"`,
    };
  }
  if (
    expected.requireLegacyCookie &&
    !document.cookie.split('; ').includes('affine_shell=legacy')
  ) {
    return {
      ready: false,
      diagnostic: `Missing affine_shell=legacy cookie on "${pathname}"`,
    };
  }
  if (/** @type {any} */ (window).__AFFINE_LEGACY_SHELL__) {
    return {
      ready: false,
      diagnostic: `Synthetic __AFFINE_LEGACY_SHELL__ is exposed on "${pathname}"`,
    };
  }
  return {
    ready: true,
    kind: 'doc',
    wsId: route.wsId,
    docId: route.docId,
    pathname,
  };
}

/**
 * Page expression for `inspectLegacyPageInPage` bound to the same route parser
 * and reserved route words that Node uses.
 */
const PAGE_INSPECT = `(${inspectLegacyPageInPage}).bind(null, (() => {
  const RESERVED_DOC_SEGMENTS = new Set(${JSON.stringify([...RESERVED_DOC_SEGMENTS])});
  ${isValidLegacyDocId}
  return ${parseLegacyWorkspaceRoute};
})())`;

/**
 * Runs inside the page and re-evaluates `inspect(expected)` on DOM mutations,
 * history changes and animation frames until it reports a ready state.
 *
 * @param {(expected: Parameters<typeof inspectLegacyPageInPage>[1]) => any} inspect
 * @param {Parameters<typeof inspectLegacyPageInPage>[1]} expected
 * @param {number} remainingMs
 */
function waitForLegacyPageInPage(inspect, expected, remainingMs) {
  return new Promise((resolve, reject) => {
    let done = false;
    let rafId = 0;
    let lastDiagnostic = `Timed out on "${window.location.pathname}"`;

    const cleanup = () => {
      done = true;
      clearTimeout(timer);
      if (rafId) cancelAnimationFrame(rafId);
      observer.disconnect();
      window.removeEventListener('popstate', scheduleCheck);
      window.removeEventListener('load', scheduleCheck);
    };

    const check = () => {
      if (done) return;
      rafId = 0;
      const status = inspect(expected);
      if (status.ready) {
        cleanup();
        resolve(status);
        return;
      }
      lastDiagnostic = status.diagnostic;
      rafId = requestAnimationFrame(check);
    };

    const scheduleCheck = () => {
      if (done || rafId) return;
      rafId = requestAnimationFrame(check);
    };

    const observer = new MutationObserver(scheduleCheck);
    observer.observe(document.documentElement || document, {
      childList: true,
      subtree: true,
      attributes: true,
    });
    window.addEventListener('popstate', scheduleCheck);
    window.addEventListener('load', scheduleCheck);

    const timer = setTimeout(
      () => {
        cleanup();
        reject(
          new Error(`Legacy shell did not mount editor: ${lastDiagnostic}`)
        );
      },
      Math.max(1, remainingMs)
    );

    check();
  });
}

/**
 * Reads the live legacy page state once, without waiting.
 *
 * @param {any} tab
 * @param {Parameters<typeof inspectLegacyPageInPage>[1]} expected
 * @returns {Promise<{ ready: true, kind: 'doc' | 'home', wsId: string, docId?: string, pathname: string } | { ready: false, diagnostic: string }>}
 */
function inspectLegacyPage(tab, expected) {
  return tab.evalJs(`${PAGE_INSPECT}(${JSON.stringify(expected)})`);
}

/**
 * Waits one animation frame in the page (event-driven, no fixed sleep).
 *
 * @param {any} tab
 */
async function nextAnimationFrame(tab) {
  await tab.evalJs(
    'new Promise(resolve => requestAnimationFrame(() => resolve(true)))'
  );
}

/**
 * Attaches strict CDP error and critical-network monitors before navigation and
 * verifies that the legacy `@affine/mobile 0.27.5` shell reaches a real
 * `/workspace/<wsId>/<docId>` document with a mounted `editor-host` and
 * semantically valid IndexedDB Yjs state.
 *
 * @param {any} tab
 * @param {string} baseUrl
 * @param {{
 *   timeoutMs?: number,
 *   navigationTimeoutMs?: number,
 *   mode?: 'fresh' | 'reopen',
 *   expectedWsId?: string,
 *   expectedDocId?: string,
 *   expectedWorkspaceDbCount?: number,
 *   requireLegacyCookie?: boolean,
 *   entryPath?: string,
 *   yjsModuleUrl?: string,
 * }} [options]
 */
export async function verifyLegacyWorkspaceReadiness(
  tab,
  baseUrl,
  options = {}
) {
  const timeoutMs =
    options.timeoutMs ??
    Number(process.env.AFFINE_LEGACY_CONTROL_TIMEOUT_MS ?? 15000);
  assert.ok(
    Number.isSafeInteger(timeoutMs) && timeoutMs > 0,
    'Legacy readiness timeout must be a positive integer'
  );
  const navigationTimeoutMs = options.navigationTimeoutMs ?? 15000;
  assert.ok(
    Number.isSafeInteger(navigationTimeoutMs) &&
      navigationTimeoutMs > 0 &&
      navigationTimeoutMs <= 2 ** 31 - 1,
    'Legacy initial navigation timeout must be a positive timer interval'
  );
  const mode = options.mode ?? 'fresh';
  const expectedWsId = options.expectedWsId ?? null;
  const expectedDocId = options.expectedDocId ?? null;
  const requireLegacyCookie = options.requireLegacyCookie ?? true;

  if (mode === 'reopen') {
    assert.ok(
      expectedWsId && isValidLegacyDocId(expectedDocId),
      'Reopen mode requires valid expectedWsId and expectedDocId'
    );
  }

  const failure = Promise.withResolvers();
  const critical = new Map();
  const workers = new Set();
  let idle = Promise.withResolvers();

  const pendingUrls = () =>
    critical.size ? `: ${Array.from(critical.values()).join(', ')}` : '';

  function finishRequest(id) {
    if (critical.delete(id) && !critical.size) {
      idle.resolve();
      idle = Promise.withResolvers();
    }
  }

  const onMessage = event => {
    const { method, params } = JSON.parse(event.data);
    if (method === 'Runtime.exceptionThrown') {
      const details = params.exceptionDetails;
      failure.reject(new Error(details.exception?.description || details.text));
    } else if (method === 'Network.requestWillBeSent') {
      const url = params.request.url;
      if (
        ['Document', 'Script', 'Stylesheet'].includes(params.type) ||
        /\.(?:wasm|m?js|css|html?)(?:[?#]|$)/i.test(url)
      ) {
        critical.set(params.requestId, url);
        if (!params.loaderId) workers.add(params.requestId);
      }
    } else if (method === 'Network.responseReceived') {
      const res = params.response;
      if (res.mimeType === 'application/wasm') {
        critical.set(params.requestId, res.url);
      }
      if (critical.has(params.requestId) && res.status >= 400) {
        failure.reject(
          new Error(`Legacy shell HTTP ${res.status}: ${res.url}`)
        );
      }
    } else if (
      method === 'Network.loadingFailed' &&
      critical.has(params.requestId)
    ) {
      failure.reject(
        new Error(`${params.errorText}: ${critical.get(params.requestId)}`)
      );
    } else if (
      method === 'Network.responseReceivedExtraInfo' &&
      workers.delete(params.requestId)
    ) {
      if (params.statusCode >= 400) {
        failure.reject(
          new Error(
            `Legacy worker HTTP ${params.statusCode}: ${critical.get(params.requestId)}`
          )
        );
      }
      finishRequest(params.requestId);
    } else if (method === 'Network.loadingFinished') {
      finishRequest(params.requestId);
    } else if (method === 'Log.entryAdded') {
      const entry = params.entry;
      if (
        entry.level === 'error' &&
        (entry.source !== 'network' || critical.has(entry.networkRequestId))
      ) {
        failure.reject(new Error(`${entry.text} ${entry.url || ''}`));
      }
    }
  };

  tab.ws.addEventListener('message', onMessage);

  const navigateAndWaitIdle = async targetUrl => {
    const nav = await tab.send('Page.navigate', { url: targetUrl });
    if (nav.errorText) {
      throw new Error(nav.errorText);
    }
    if (critical.size) {
      await idle.promise;
    }
  };

  const entryUrl =
    mode === 'reopen'
      ? `${baseUrl}/workspace/${encodeURIComponent(/** @type {string} */ (expectedWsId))}/${encodeURIComponent(/** @type {string} */ (expectedDocId))}`
      : `${baseUrl}${options.entryPath ?? '/?shell=legacy'}`;
  let deadlineTimer = setTimeout(() => {
    failure.reject(
      new Error(
        `Legacy shell initial navigation timed out after ${navigationTimeoutMs}ms${pendingUrls()}`
      )
    );
  }, navigationTimeoutMs);

  try {
    await Promise.race([failure.promise, navigateAndWaitIdle(entryUrl)]);
    const deadlineAt = Date.now() + timeoutMs;
    const remainingMs = () => deadlineAt - Date.now();
    clearTimeout(deadlineTimer);

    // Bound operations that cannot check the readiness deadline themselves.
    const backstopMs = timeoutMs + 2000;
    deadlineTimer = setTimeout(() => {
      failure.reject(
        new Error(
          `Legacy shell startup timed out after ${backstopMs}ms${pendingUrls()}`
        )
      );
    }, backstopMs);

    return await Promise.race([
      failure.promise,
      (async () => {
        let navigatedFromHome = false;
        let lockedWsId = expectedWsId;
        let lockedDocId = expectedDocId;
        /** @type {{ wsId: string, docId: string, pathname: string }} */
        let mounted;

        while (true) {
          const left = remainingMs();
          if (left <= 0) {
            throw new Error(
              `Legacy shell readiness timed out after ${timeoutMs}ms`
            );
          }

          const expected = {
            allowHome: mode === 'fresh' && !navigatedFromHome,
            wsId: lockedWsId,
            docId: lockedDocId,
            requireLegacyCookie,
          };
          let state;
          do {
            if (critical.size) await idle.promise;
            state = await tab.evalJs(
              `(${waitForLegacyPageInPage})(${PAGE_INSPECT}, ${JSON.stringify(expected)}, ${Math.max(1, remainingMs())})`
            );
          } while (critical.size);

          if (state.kind === 'doc') {
            mounted = {
              wsId: state.wsId,
              docId: state.docId,
              pathname: state.pathname,
            };
            break;
          }

          // Fresh launch landed on `/workspace/<wsId>/home`: lock the workspace,
          // read root `meta.pages` from existing IndexedDB without creating a
          // DB, then lock the selected document and navigate once.
          lockedWsId = state.wsId;
          const Y = await loadYjs(options.yjsModuleUrl);
          let resolvedDocId = null;
          let lastHomeError = `Workspace "${state.wsId}" root document has no catalog docId`;
          while (remainingMs() > 0) {
            const rawRoot = await tab.evalJs(
              `(${readExistingWorkspaceRecordsInPage})(${JSON.stringify(state.wsId)}, ${JSON.stringify([state.wsId])})`
            );
            if (rawRoot && !rawRoot.error) {
              const merged = mergeYjsRecord(Y, rawRoot.docs?.[state.wsId]);
              if (merged.payloadCount > 0) {
                const catalog = extractCatalogDocIds(merged.doc);
                if (catalog.length > 0) {
                  resolvedDocId = catalog[0];
                  break;
                }
                lastHomeError = `Root document "${state.wsId}" meta.pages contains no valid docId`;
              } else {
                lastHomeError = `IndexedDB local:workspace:${state.wsId} has no root document records`;
              }
            } else if (rawRoot?.error) {
              lastHomeError = rawRoot.error;
            }

            // Check if the shell already navigated away from /home on its own.
            const currentPath = await tab.evalJs('window.location.pathname');
            if (parseLegacyWorkspaceRoute(currentPath).kind === 'doc') {
              break;
            }
            await nextAnimationFrame(tab);
          }

          if (resolvedDocId) {
            navigatedFromHome = true;
            lockedDocId = resolvedDocId;
            const deepLink = `${baseUrl}/workspace/${encodeURIComponent(state.wsId)}/${encodeURIComponent(resolvedDocId)}`;
            await navigateAndWaitIdle(deepLink);
            continue;
          }

          const currentPath = await tab.evalJs('window.location.pathname');
          if (parseLegacyWorkspaceRoute(currentPath).kind === 'doc') {
            continue;
          }
          throw new Error(
            `Legacy shell stopped on ${state.pathname} without a readable document catalog: ${lastHomeError}`
          );
        }

        // Every persistence result counts only while the live page still shows
        // the mounted document, so a shell that falls back to another route or
        // unmounts the editor before IndexedDB settles never passes.
        const mountedExpectation = {
          allowHome: false,
          wsId: mounted.wsId,
          docId: mounted.docId,
          requireLegacyCookie,
        };
        const lostMount = diagnostic =>
          `Legacy shell lost the mounted document ${mounted.pathname}: ${diagnostic}`;
        let verifiedCatalog = null;
        while (true) {
          const idbCheck = await inspectLegacyWorkspacePersistence(
            tab,
            mounted.wsId,
            mounted.docId,
            { yjsModuleUrl: options.yjsModuleUrl }
          );
          const live = await inspectLegacyPage(tab, mountedExpectation);
          let notReady;
          if (!live.ready) {
            notReady = lostMount(live.diagnostic);
          } else if (!idbCheck.ok) {
            notReady = `Legacy shell IndexedDB persistence check failed: ${idbCheck.reason}`;
          } else {
            verifiedCatalog = idbCheck.catalogDocIds;
            break;
          }
          if (remainingMs() <= 0) {
            throw new Error(notReady);
          }
          await nextAnimationFrame(tab);
        }

        let workspaceDbNames = null;
        if (
          mode === 'reopen' ||
          options.expectedWorkspaceDbCount !== undefined
        ) {
          workspaceDbNames = await listLegacyWorkspaceDatabases(tab);
          if (options.expectedWorkspaceDbCount !== undefined) {
            assert.equal(
              workspaceDbNames.length,
              options.expectedWorkspaceDbCount,
              `Expected ${options.expectedWorkspaceDbCount} local:workspace:* databases after reopen, found ${workspaceDbNames.length}: [${workspaceDbNames.join(', ')}]`
            );
          }
        }

        const final = await inspectLegacyPage(tab, mountedExpectation);
        if (!final.ready) {
          throw new Error(lostMount(final.diagnostic));
        }

        return {
          wsId: mounted.wsId,
          docId: mounted.docId,
          pathname: mounted.pathname,
          navigatedFromHome,
          catalogDocIds: verifiedCatalog,
          workspaceDbNames,
        };
      })(),
    ]);
  } finally {
    clearTimeout(deadlineTimer);
    tab.ws.removeEventListener('message', onMessage);
  }
}

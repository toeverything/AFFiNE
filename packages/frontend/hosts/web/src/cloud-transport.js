import { formatAccountScope } from './idb-storage.js';

const SESSION_ENDPOINT = '/api/auth/session';

/** Resolve URLs against the Web deployment and reject credentials and foreign origins. */
function sameOriginUrl(input, origin, socket = false) {
  const base = new URL(origin);
  if (socket) base.protocol = base.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = new URL(input, base);
  if (socket && (url.protocol === 'https:' || url.protocol === 'http:')) {
    url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  }
  if (url.origin !== base.origin || url.username || url.password) {
    throw new TypeError('Cloud transport requires a same-origin URL');
  }
  return url;
}

export function readCookieValue(name, doc = globalThis.document) {
  for (const part of (doc?.cookie ?? '').split(';')) {
    const entry = part.trim();
    const eq = entry.indexOf('=');
    if (eq < 0 || entry.slice(0, eq) !== name) continue;
    const value = entry.slice(eq + 1);
    try {
      return decodeURIComponent(value);
    } catch {
      return value;
    }
  }
  return null;
}

export function createWebHttpTransport({
  origin = globalThis.location.origin,
  fetchImpl = globalThis.fetch.bind(globalThis),
  document = globalThis.document,
  credentialsMode,
} = {}) {
  /** Check a request and give its `fetch` arguments, or `null` for another account. */
  function prepare({
    url,
    method = 'GET',
    headers,
    body,
    credentials = 'same-origin',
    accountId,
  }) {
    if (!['GET', 'HEAD', 'POST', 'PUT', 'DELETE', 'OPTIONS'].includes(method)) {
      throw new TypeError('Unsupported HTTP method');
    }
    if (method === 'HEAD' && body != null) {
      throw new TypeError('A HEAD request has no body');
    }
    if (
      (credentials !== 'same-origin' && credentials !== 'omit') ||
      (credentialsMode && credentialsMode !== credentials)
    ) {
      throw new TypeError('Unsupported HTTP credentials mode');
    }
    if (
      body != null &&
      !(body instanceof ArrayBuffer || body instanceof Uint8Array)
    ) {
      throw new TypeError('Expected a byte buffer');
    }
    const endpoint = sameOriginUrl(url, origin);
    if (credentialsMode) {
      headers = new Headers(headers);
      for (const name of ['authorization', 'cookie', 'x-affine-csrf-token']) {
        headers.delete(name);
      }
      if (credentials === 'same-origin') {
        // The session endpoint names the user of the HttpOnly session cookie, and its answer
        // sets `affine_user_id` again after a browser restart dropped it. The caller checks
        // that user, so this read goes out whatever the cookie names. Any other request of an
        // account waits for a cookie that names the account.
        const sessionProbe =
          method === 'GET' && endpoint.pathname === SESSION_ENDPOINT;
        if (
          accountId &&
          !sessionProbe &&
          readCookieValue('affine_user_id', document) !== accountId
        ) {
          return null;
        }
        if (method !== 'GET' && method !== 'HEAD' && method !== 'OPTIONS') {
          const csrf = readCookieValue('affine_csrf_token', document);
          if (csrf) headers.set('x-affine-csrf-token', csrf);
        }
      }
    }
    return {
      endpoint,
      init: {
        method,
        headers,
        body,
        credentials,
        mode: 'same-origin',
        redirect: 'error',
        cache: 'no-store',
      },
    };
  }

  return {
    async request(options) {
      const prepared = prepare(options);
      if (!prepared)
        return { status: 401, headers: [], body: new Uint8Array() };
      const { signal } = options;
      const timeout =
        credentialsMode === 'same-origin' && !signal
          ? new AbortController()
          : null;
      const timer = timeout
        ? setTimeout(() => timeout.abort(), 15_000)
        : undefined;
      try {
        const response = await fetchImpl(prepared.endpoint, {
          ...prepared.init,
          signal: signal ?? timeout?.signal,
        });
        return {
          status: response.status,
          headers: [...response.headers],
          body: new Uint8Array(await response.arrayBuffer()),
        };
      } finally {
        if (timeout) clearTimeout(timer);
      }
    },
    startRequest(options) {
      const abort = new AbortController();
      const timer = setTimeout(() => abort.abort(), 15_000);
      const result = this.request({ ...options, signal: abort.signal }).finally(
        () => clearTimeout(timer)
      );
      return { result, cancel: () => abort.abort() };
    },
    /**
     * Send a request and give its body as it arrives. `head` resolves with the status and the
     * headers, `read()` resolves the next chunk, or `null` after the last one, and `cancel()`
     * aborts the transfer, also before `head` resolves. The response has no time limit.
     */
    openStream(options) {
      const prepared = prepare(options);
      if (!prepared) {
        return {
          head: Promise.resolve({ status: 401, headers: [] }),
          read: async () => null,
          cancel() {},
        };
      }
      const abort = new AbortController();
      let reader = null;
      const head = fetchImpl(prepared.endpoint, {
        ...prepared.init,
        signal: abort.signal,
      }).then(response => {
        reader = response.body?.getReader() ?? null;
        return { status: response.status, headers: [...response.headers] };
      });
      // A caller that cancels before the head does not wait for it.
      head.catch(() => {});
      return {
        head,
        async read() {
          await head;
          if (!reader) return null;
          for (;;) {
            const { done, value } = await reader.read();
            if (done) return null;
            if (value.byteLength > 0) return value;
          }
        },
        cancel() {
          abort.abort();
        },
      };
    },
    readCookie: name => readCookieValue(name, document),
  };
}

export function createWebSocketDriver({
  origin = globalThis.location.origin,
  WebSocketImpl = globalThis.WebSocket,
} = {}) {
  return {
    connect(input, { onOpen, onText, onBinary, onClose, onError } = {}) {
      const socket = new WebSocketImpl(sameOriginUrl(input, origin, true));
      socket.binaryType = 'arraybuffer';
      socket.addEventListener('open', () => onOpen?.());
      socket.addEventListener('message', ({ data }) => {
        if (typeof data === 'string') onText?.(data);
        else onBinary?.(new Uint8Array(data));
      });
      socket.addEventListener('close', ({ code, reason, wasClean }) =>
        onClose?.({ code, reason, wasClean })
      );
      socket.addEventListener('error', () => onError?.());
      const send = data => {
        if (socket.readyState !== WebSocketImpl.OPEN) {
          throw new Error('WebSocket is not open');
        }
        socket.send(data);
      };
      return {
        sendText(text) {
          if (typeof text !== 'string') throw new TypeError('Expected text');
          send(text);
        },
        sendBinary(bytes) {
          if (!(bytes instanceof Uint8Array))
            throw new TypeError('Expected a byte buffer');
          send(bytes);
        },
        close: (code, reason) => socket.close(code, reason),
      };
    },
  };
}

export class GenerationConflict extends Error {
  constructor(current) {
    super('Credential generation changed');
    this.name = 'GenerationConflict';
    this.current = current;
  }
}

const records = 'records';
const retiredEpochLimit = 32;
const vaultRevision = Symbol('affine.vault.revision');
const ambiguousRevision = Symbol('ambiguous revision');

export function getVaultRevision(record) {
  return record?.[vaultRevision];
}

/** Store only session metadata. The browser owns the HTTP-only cookies. */
export function createWebCredentialVault({
  indexedDB = globalThis.indexedDB,
  locks = globalThis.navigator?.locks,
  origin = globalThis.location.origin,
  dbName = 'affine:credential-vault',
} = {}) {
  const observedRevision = new Map();
  /** @type {IDBDatabase | undefined} */
  let connection;
  let opening;
  const open = () =>
    (opening ??= new Promise((resolve, reject) => {
      const request = indexedDB.open(dbName, 1);
      request.onupgradeneeded = () => request.result.createObjectStore(records);
      request.onsuccess = () => {
        const db = request.result;
        connection = db;
        const invalidate = () => {
          if (connection === db) {
            connection = undefined;
            opening = undefined;
          }
        };
        db.onclose = invalidate;
        db.onversionchange = () => {
          db.close();
          invalidate();
        };
        resolve(db);
      };
      request.onerror = () => reject(request.error);
    }).catch(error => {
      opening = undefined;
      throw error;
    }));

  const keyFor = scope => {
    sameOriginUrl(scope.origin, origin);
    return formatAccountScope(scope);
  };

  async function read(key) {
    const db = await open();
    const tx = db.transaction(records);
    const store = tx.objectStore(records);
    return new Promise((resolve, reject) => {
      const request = key === undefined ? store.getAll() : store.get(key);
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = () =>
        reject(tx.error ?? new Error('Credential vault read aborted'));
      request.onerror = () => reject(request.error);
    });
  }

  async function mutate(scope, expectedGeneration, next, snapshot) {
    const key = keyFor(scope);
    const expectedRevision =
      snapshot === undefined
        ? observedRevision.get(key)
        : typeof snapshot === 'number'
          ? snapshot
          : getVaultRevision(snapshot);
    const transaction = async () => {
      const db = await open();
      return new Promise((resolve, reject) => {
        const tx = db.transaction(records, 'readwrite');
        const store = tx.objectStore(records);
        const request = store.get(key);
        let conflict;
        let revision;
        tx.oncomplete = () => {
          if (conflict) {
            reject(conflict);
            return;
          }
          observedRevision.set(key, revision);
          resolve();
        };
        tx.onabort = () =>
          reject(tx.error ?? new Error('Credential vault write aborted'));
        request.onsuccess = () => {
          const entry = request.result;
          const currentRecord = entry?.record ?? null;
          const current = currentRecord?.generation ?? null;
          const currentRevision = entry?.revision ?? 0;
          let retiredEpochs = entry?.retiredEpochs ?? [];
          const oldEpoch = currentRecord?.sessionEpoch;
          const newEpoch = next?.sessionEpoch;
          const staleRevision =
            expectedGeneration !== null && expectedRevision !== currentRevision;
          const staleEpoch =
            next &&
            currentRecord &&
            ((newEpoch != null && retiredEpochs.includes(newEpoch)) ||
              (oldEpoch !== newEpoch &&
                (next.pendingRefresh || next.sessionExpired)));
          if (
            current !== expectedGeneration ||
            staleRevision ||
            staleEpoch ||
            (next
              ? current !== null && next.generation <= current
              : current === null)
          ) {
            conflict = new GenerationConflict(current);
          } else {
            const sessionChanged =
              !currentRecord || !next || oldEpoch !== newEpoch;
            revision = currentRevision + Number(sessionChanged);
            if (!currentRecord) {
              // A new login can reuse an epoch. The revision distinguishes its snapshots.
              retiredEpochs = retiredEpochs.filter(epoch => epoch !== newEpoch);
            } else if (sessionChanged && oldEpoch != null) {
              retiredEpochs = [
                ...retiredEpochs
                  .filter(epoch => epoch !== oldEpoch)
                  .slice(1 - retiredEpochLimit),
                oldEpoch,
              ];
            }
            store.put({ revision, retiredEpochs, record: next }, key);
          }
          tx.commit?.();
        };
      });
    };
    if (typeof locks?.request === 'function') {
      return locks.request(`affine:vault:${key}`, transaction);
    }
    return transaction();
  }

  return {
    async accounts() {
      return (await read()).flatMap(({ record }) =>
        record ? [record.scope] : []
      );
    },
    async load(scope) {
      const key = keyFor(scope);
      const entry = await read(key);
      const revision = entry?.revision ?? 0;
      const observed = observedRevision.get(key);
      observedRevision.set(
        key,
        observed === undefined || observed === revision
          ? revision
          : ambiguousRevision
      );
      if (!entry?.record) return null;
      return Object.defineProperty({ ...entry.record }, vaultRevision, {
        value: revision,
      });
    },
    async compareAndSwap(
      expectedGeneration,
      record,
      expectedRevision = getVaultRevision(record)
    ) {
      if (
        !Number.isSafeInteger(record.generation) ||
        record.generation < 0 ||
        record.credential?.kind !== 'cookie'
      ) {
        throw new TypeError('Invalid cookie credential record');
      }
      const { scope, generation, sessionEpoch, session, pendingRefresh } =
        record;
      await mutate(
        scope,
        expectedGeneration,
        structuredClone({
          scope: { origin: new URL(scope.origin).origin, userId: scope.userId },
          generation,
          sessionEpoch,
          session,
          credential: { kind: 'cookie' },
          pendingRefresh,
          sessionExpired: Boolean(record.sessionExpired),
        }),
        expectedRevision
      );
    },
    remove(scope, expectedGeneration, expectedRevision) {
      return mutate(scope, expectedGeneration, null, expectedRevision);
    },
  };
}

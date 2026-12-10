import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  createWebCredentialVault,
  createWebHttpTransport,
  createWebSocketDriver,
  GenerationConflict,
  getVaultRevision,
} from '../src/cloud-transport.js';
import { createMemoryIdbFactory } from './memory-idb.mjs';

const origin = 'https://example.com';

void test('HTTP forwards raw bytes and headers using only same-origin requests', async () => {
  const calls = [];
  const transport = createWebHttpTransport({
    origin,
    document: { cookie: 'other=2; csrf=a%3Db; malformed=%Q' },
    async fetchImpl(url, init) {
      calls.push({ url: url.href, ...init });
      return new Response(Uint8Array.of(0, 255), {
        status: 409,
        headers: { 'x-returned': 'value' },
      });
    },
  });
  const body = Uint8Array.of(6, 7, 8).subarray(1);
  const response = await transport.request({
    url: '/bytes',
    method: 'PUT',
    body,
    headers: { 'x-sent': 'value' },
    credentials: 'omit',
  });
  assert.deepEqual(response, {
    status: 409,
    headers: [['x-returned', 'value']],
    body: Uint8Array.of(0, 255),
  });
  assert.deepEqual(calls, [
    {
      url: origin + '/bytes',
      method: 'PUT',
      headers: { 'x-sent': 'value' },
      body,
      credentials: 'omit',
      mode: 'same-origin',
      redirect: 'error',
      cache: 'no-store',
      signal: undefined,
    },
  ]);
  for (const url of [
    '//other.example/bytes',
    'http://example.com/bytes',
    'https://user@example.com/bytes',
  ]) {
    await assert.rejects(transport.request({ url }), /same-origin/);
  }
  assert.equal(calls.length, 1);
  assert.equal(transport.readCookie('csrf'), 'a=b');
  assert.equal(transport.readCookie('malformed'), '%Q');
  assert.equal(transport.readCookie('missing'), null);
});

void test('HTTP sends a HEAD request without a body or cookies', async () => {
  const calls = [];
  const transport = createWebHttpTransport({
    origin,
    document: { cookie: '' },
    async fetchImpl(url, init) {
      calls.push({ url: url.href, ...init });
      return new Response(null, {
        status: 200,
        headers: { 'publish-mode': 'edgeless' },
      });
    },
  });
  const response = await transport.request({
    url: '/api/workspaces/ws/public-docs/doc',
    method: 'HEAD',
    credentials: 'omit',
  });
  assert.deepEqual(response, {
    status: 200,
    headers: [['publish-mode', 'edgeless']],
    body: new Uint8Array(),
  });
  assert.deepEqual(calls, [
    {
      url: origin + '/api/workspaces/ws/public-docs/doc',
      method: 'HEAD',
      headers: undefined,
      body: undefined,
      credentials: 'omit',
      mode: 'same-origin',
      redirect: 'error',
      cache: 'no-store',
      signal: undefined,
    },
  ]);
  await assert.rejects(
    transport.request({
      url: '/bytes',
      method: 'HEAD',
      body: Uint8Array.of(1),
      credentials: 'omit',
    }),
    /no body/
  );
  assert.equal(calls.length, 1);
});

void test('HTTP bypasses the browser cache on repeated GET requests without extra headers', async () => {
  const calls = [];
  const statuses = [200, 403];
  const transport = createWebHttpTransport({
    origin,
    document: { cookie: '' },
    async fetchImpl(url, init) {
      calls.push({ url: url.href, ...init });
      const status = statuses.shift();
      return new Response(Uint8Array.of(status === 200 ? 1 : 0), { status });
    },
  });
  const first = await transport.request({
    url: '/api/workspaces/ws/public-docs/doc',
    credentials: 'omit',
  });
  const second = await transport.request({
    url: '/api/workspaces/ws/public-docs/doc',
    credentials: 'omit',
  });
  assert.equal(first.status, 200);
  assert.equal(second.status, 403);
  assert.deepEqual(
    calls.map(call => ({
      url: call.url,
      method: call.method,
      headers: call.headers,
      credentials: call.credentials,
      mode: call.mode,
      redirect: call.redirect,
      cache: call.cache,
    })),
    [
      {
        url: origin + '/api/workspaces/ws/public-docs/doc',
        method: 'GET',
        headers: undefined,
        credentials: 'omit',
        mode: 'same-origin',
        redirect: 'error',
        cache: 'no-store',
      },
      {
        url: origin + '/api/workspaces/ws/public-docs/doc',
        method: 'GET',
        headers: undefined,
        credentials: 'omit',
        mode: 'same-origin',
        redirect: 'error',
        cache: 'no-store',
      },
    ]
  );
});

void test('WebSocket sends and receives text and byte frames without protocol handling', () => {
  const events = [];
  let socket;
  class TestSocket extends EventTarget {
    static OPEN = 1;
    readyState = TestSocket.OPEN;
    sent = [];
    constructor(url) {
      super();
      this.url = url.href;
      socket = this;
    }
    send(data) {
      this.sent.push(data);
    }
    close(code, reason) {
      events.push([code, reason]);
    }
  }
  const driver = createWebSocketDriver({ origin, WebSocketImpl: TestSocket });
  assert.throws(() => driver.connect('ws://example.com/bytes'), /same-origin/);
  assert.throws(
    () => driver.connect('wss://other.example/bytes'),
    /same-origin/
  );
  const connection = driver.connect('/bytes', {
    onOpen: () => events.push('open'),
    onText: data => events.push(data),
    onBinary: data => events.push(data),
  });
  const bytes = Uint8Array.of(0, 255);
  assert.equal(socket.binaryType, 'arraybuffer');
  assert.equal(socket.url, 'wss://example.com/bytes');
  socket.dispatchEvent(new Event('open'));
  socket.dispatchEvent(new MessageEvent('message', { data: 'received' }));
  socket.dispatchEvent(new MessageEvent('message', { data: bytes.buffer }));
  connection.sendText('sent');
  connection.sendBinary(bytes);
  connection.close(1000, 'done');
  assert.deepEqual(events, ['open', 'received', bytes, [1000, 'done']]);
  assert.deepEqual(socket.sent, ['sent', bytes]);
});

void test('vault commits cookie metadata and refresh intent with a scoped generation check', async () => {
  const indexedDB = createMemoryIdbFactory();
  const requests = [];
  const create = () =>
    createWebCredentialVault({
      indexedDB,
      origin,
      locks: {
        request(name, callback) {
          requests.push(name);
          return callback();
        },
      },
    });
  const vault = create();
  const scope = { origin, userId: 'alice@example.com' };
  const other = { origin, userId: 'bob@example.com' };
  const initial = {
    scope,
    generation: 1,
    sessionEpoch: 'epoch-1',
    session: { label: 'Session' },
    credential: { kind: 'cookie' },
    pendingRefresh: null,
    sessionExpired: false,
  };
  assert.equal(await vault.load(scope), null);
  await vault.compareAndSwap(null, initial);
  await vault.compareAndSwap(null, { ...initial, scope: other });
  const pending = {
    ...initial,
    generation: 2,
    sessionExpired: true,
    pendingRefresh: {
      expectedGeneration: 1,
      sessionEpoch: 'epoch-1',
      attemptId: 'attempt-1',
    },
  };
  await vault.compareAndSwap(1, pending);
  const reopened = create();
  assert.deepEqual(await reopened.load(scope), pending);
  assert.deepEqual(await reopened.accounts(), [scope, other]);
  const conflict = generation => error =>
    error instanceof GenerationConflict && error.current === generation;
  await assert.rejects(reopened.remove(scope, 1), conflict(2));
  await reopened.remove(scope, 2);
  assert.equal(await vault.load(scope), null);
  assert.deepEqual(await vault.accounts(), [other]);
  await assert.rejects(
    vault.compareAndSwap(2, { ...pending, generation: 3 }),
    conflict(null)
  );
  await assert.rejects(reopened.remove(scope, null), conflict(null));
  await vault.compareAndSwap(null, {
    ...initial,
    sessionEpoch: 'epoch-2',
  });
  await assert.rejects(reopened.remove(scope, 2), conflict(1));
  assert.equal(
    requests[0],
    'affine:vault:https%3A%2F%2Fexample.com@alice%40example.com'
  );
  const relogged = await reopened.load(scope);
  assert.equal(relogged.sessionEpoch, 'epoch-2');
  await assert.rejects(reopened.compareAndSwap(1, pending), conflict(1));
  await vault.compareAndSwap(1, { ...relogged, generation: 2 });
  assert.equal((await reopened.load(scope)).generation, 2);
});

void test('a reused generation and epoch cannot authorize a stale snapshot after logout', async () => {
  const indexedDB = createMemoryIdbFactory();
  const options = { indexedDB, origin };
  const first = createWebCredentialVault(options);
  const stale = createWebCredentialVault(options);
  const scope = { origin, userId: 'alice@example.com' };
  const record = {
    scope,
    generation: 1,
    sessionEpoch: 1,
    session: { label: 'first' },
    credential: { kind: 'cookie' },
    pendingRefresh: null,
  };
  await first.compareAndSwap(null, record);
  assert.equal((await first.load(scope)).generation, 1);
  assert.equal((await stale.load(scope)).sessionEpoch, 1);
  await first.remove(scope, 1);
  assert.equal(await first.load(scope), null);
  assert.deepEqual(await first.accounts(), []);
  const store = indexedDB
    .getMeta('affine:credential-vault')
    .stores.get('records');
  assert.deepEqual(
    [...store.records.values()].map(row => row.value),
    [{ revision: 2, retiredEpochs: [1], record: null }]
  );

  await first.compareAndSwap(null, { ...record, session: { label: 'new' } });
  const conflict = error =>
    error instanceof GenerationConflict && error.current === 1;
  const [removed, written] = await Promise.allSettled([
    stale.remove(scope, 1),
    stale.compareAndSwap(1, { ...record, generation: 2 }),
  ]);
  for (const result of [removed, written]) {
    assert.equal(result.status, 'rejected');
    assert.ok(conflict(result.reason));
  }
  const current = await first.load(scope);
  assert.equal(current.session.label, 'new');
  await first.compareAndSwap(1, { ...current, generation: 2 });
  await first.remove(scope, 2);
  assert.equal(await first.load(scope), null);
});

void test('the credential vault reopens after a connection closes and reports read and write aborts', async () => {
  const connections = [];
  let abortMode;
  const indexedDB = {
    open() {
      const db = {
        transaction(_names, mode = 'readonly') {
          const request = { result: undefined };
          const tx = {
            error: null,
            objectStore: () => ({
              get: () => request,
              getAll: () => request,
            }),
          };
          queueMicrotask(() => {
            if (abortMode === mode) tx.onabort();
            else tx.oncomplete();
          });
          return tx;
        },
      };
      connections.push(db);
      const request = { result: db };
      queueMicrotask(() => request.onsuccess());
      return request;
    },
  };
  const vault = createWebCredentialVault({ indexedDB, origin, locks: null });
  const scope = { origin, userId: 'alice@example.com' };
  assert.equal(await vault.load(scope), null);
  connections[0].onclose();
  assert.equal(await vault.load(scope), null);
  assert.equal(connections.length, 2);
  connections[0].onclose();
  abortMode = 'readonly';
  await assert.rejects(vault.load(scope), /Credential vault read aborted/);
  abortMode = 'readwrite';
  await assert.rejects(
    vault.compareAndSwap(null, {
      scope,
      generation: 1,
      sessionEpoch: 'epoch',
      session: {},
      credential: { kind: 'cookie' },
    }),
    /Credential vault write aborted/
  );
  assert.equal(connections.length, 2);
});

void test('vault changes require the loaded revision after the same instance sees a new login', async () => {
  const options = { indexedDB: createMemoryIdbFactory(), origin };
  const writer = createWebCredentialVault(options);
  const reader = createWebCredentialVault(options);
  for (const operation of ['save', 'remove']) {
    const scope = { origin, userId: operation + '@example.com' };
    const record = {
      scope,
      generation: 1,
      sessionEpoch: 1,
      session: {},
      credential: { kind: 'cookie' },
      pendingRefresh: null,
      sessionExpired: false,
    };
    await writer.compareAndSwap(null, record);
    const s1 = await reader.load(scope);
    assert.equal(getVaultRevision(s1), 1);
    assert.deepEqual(s1, record);
    await writer.remove(scope, 1);
    assert.equal(await reader.load(scope), null);
    await writer.compareAndSwap(null, record);
    const s2 = await reader.load(scope);
    assert.equal(getVaultRevision(s2), 3);

    const updated = { ...s2, generation: 2 };
    const conflict = error =>
      error instanceof GenerationConflict && error.current === 1;
    for (const revision of [undefined, s1, getVaultRevision(s1)]) {
      await assert.rejects(
        reader.compareAndSwap(1, updated, revision),
        conflict
      );
      await assert.rejects(reader.remove(scope, 1, revision), conflict);
    }
    assert.deepEqual(await writer.load(scope), record);
    if (operation === 'save') {
      s2.generation = 2;
      await reader.compareAndSwap(1, s2);
      assert.deepEqual(await writer.load(scope), updated);
    } else {
      await reader.remove(scope, 1, getVaultRevision(s2));
      assert.equal(await writer.load(scope), null);
    }
  }
});

void test('an expired session can be replaced and a retired epoch cannot refresh it', async () => {
  const indexedDB = createMemoryIdbFactory();
  const first = createWebCredentialVault({ indexedDB, origin });
  const scope = { origin, userId: 'alice@example.com' };
  const expired = {
    scope,
    generation: 2,
    sessionEpoch: 1,
    session: {},
    credential: { kind: 'cookie' },
    pendingRefresh: null,
    sessionExpired: true,
  };
  await first.compareAndSwap(null, expired);
  await first.compareAndSwap(2, {
    ...expired,
    generation: 3,
    sessionEpoch: 2,
    sessionExpired: false,
  });
  const current = await first.load(scope);
  assert.equal(current.sessionEpoch, 2);
  assert.equal(current.sessionExpired, false);

  const unopened = createWebCredentialVault({ indexedDB, origin });
  for (const fields of [
    { sessionEpoch: 1, pendingRefresh: { attemptId: 'old' } },
    { sessionEpoch: 1 },
    { sessionEpoch: 3, sessionExpired: true },
  ]) {
    await assert.rejects(
      unopened.compareAndSwap(3, { ...current, generation: 4, ...fields }),
      error => error instanceof GenerationConflict && error.current === 3
    );
  }
  await first.compareAndSwap(3, {
    ...current,
    generation: 4,
    pendingRefresh: { attemptId: 'current' },
  });
  assert.equal((await first.load(scope)).generation, 4);
});

void test('Desktop cloud and public transports enforce separate cookie and CSRF paths', async () => {
  const calls = [];
  let cookieReads = 0;
  const document = {
    get cookie() {
      cookieReads++;
      return 'affine_user_id=lin; affine_csrf_token=verified';
    },
  };
  const options = {
    origin,
    document,
    async fetchImpl(url, init) {
      calls.push([url.pathname, init.credentials, [...init.headers]]);
      return new Response('{}');
    },
  };
  const anonymous = createWebHttpTransport({
    ...options,
    credentialsMode: 'omit',
  });
  const authenticated = createWebHttpTransport({
    ...options,
    credentialsMode: 'same-origin',
  });
  const request = {
    url: '/graphql',
    method: 'POST',
    headers: {
      cookie: 'unexpected',
      authorization: 'unexpected',
      'x-affine-csrf-token': 'unexpected',
    },
  };
  await anonymous.request({ ...request, credentials: 'omit' });
  await assert.rejects(anonymous.request(request), /credentials mode/);
  assert.equal(cookieReads, 0);
  await authenticated.request({ ...request, accountId: 'lin' });
  assert.equal(
    (await authenticated.request({ ...request, accountId: 'another-user' }))
      .status,
    401
  );
  assert.deepEqual(calls, [
    ['/graphql', 'omit', []],
    ['/graphql', 'same-origin', [['x-affine-csrf-token', 'verified']]],
  ]);
  await authenticated.request({
    url: '/api/auth/sessions/revoke-all',
    method: 'POST',
    credentials: 'same-origin',
    accountId: 'lin',
  });
  assert.deepEqual(calls.at(-1), [
    '/api/auth/sessions/revoke-all',
    'same-origin',
    [['x-affine-csrf-token', 'verified']],
  ]);
});

void test('the session read goes out whatever the user cookie names and other account requests wait for the account', async () => {
  const requests = [
    ['GET', '/api/auth/session', true],
    ['HEAD', '/api/auth/session', false],
    ['GET', '/api/auth/sessions', false],
    ['POST', '/graphql', false],
    ['GET', '/api/workspaces/ws/blobs/v1/key', false],
  ];
  // (cookie, it names the account): a browser restart drops `affine_user_id`.
  for (const [cookie, named] of [
    ['', false],
    ['affine_user_id=', false],
    ['affine_user_id=bob', false],
    ['affine_user_id=lin', true],
  ]) {
    const calls = [];
    const transport = createWebHttpTransport({
      origin,
      document: { cookie },
      credentialsMode: 'same-origin',
      async fetchImpl(url, init) {
        calls.push([init.method, url.pathname]);
        return new Response(init.method === 'HEAD' ? null : '{}');
      },
    });
    for (const [method, url, probe] of requests) {
      const sent = named || probe;
      const before = calls.length;
      const response = await transport.request({
        url,
        method,
        accountId: 'lin',
      });
      assert.equal(calls.length - before, sent ? 1 : 0, `${cookie} ${url}`);
      assert.equal(response.status, sent ? 200 : 401, `${cookie} ${url}`);
    }
    const stream = transport.openStream({ url: '/graphql', accountId: 'lin' });
    assert.equal((await stream.head).status, named ? 200 : 401, cookie);
    assert.equal(calls.length, named ? requests.length + 1 : 1, cookie);
  }
});

void test('HTTP streams give each chunk as it arrives and cancel the fetch', async () => {
  let controller;
  const calls = [];
  const transport = createWebHttpTransport({
    origin,
    document: { cookie: 'affine_user_id=lin; affine_csrf_token=verified' },
    credentialsMode: 'same-origin',
    async fetchImpl(url, init) {
      calls.push({ url: url.href, ...init, headers: [...init.headers] });
      const body = new ReadableStream({
        start(c) {
          controller = c;
        },
      });
      return new Response(body, {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      });
    },
  });
  const request = {
    url: '/api/items',
    method: 'POST',
    headers: { accept: 'text/event-stream', authorization: 'unexpected' },
    body: Uint8Array.of(1),
  };
  const other = transport.openStream({ ...request, accountId: 'another-user' });
  assert.equal((await other.head).status, 401);
  assert.equal(await other.read(), null);
  assert.equal(calls.length, 0);
  const stream = transport.openStream({ ...request, accountId: 'lin' });
  const head = await stream.head;
  assert.equal(head.status, 200);
  assert.deepEqual(head.headers, [['content-type', 'text/event-stream']]);
  const [call] = calls;
  assert.equal(call.url, origin + '/api/items');
  assert.equal(call.redirect, 'error');
  assert.equal(call.mode, 'same-origin');
  assert.deepEqual(call.headers, [
    ['accept', 'text/event-stream'],
    ['x-affine-csrf-token', 'verified'],
  ]);
  // Each read waits for the next chunk that the server sends.
  const first = stream.read();
  controller.enqueue(new TextEncoder().encode('one'));
  assert.equal(new TextDecoder().decode(await first), 'one');
  controller.enqueue(new Uint8Array());
  controller.enqueue(new TextEncoder().encode('two'));
  assert.equal(new TextDecoder().decode(await stream.read()), 'two');
  controller.close();
  assert.equal(await stream.read(), null);
  assert.equal(call.signal.aborted, false);
  stream.cancel();
  assert.equal(call.signal.aborted, true);
  assert.throws(
    () => transport.openStream({ ...request, url: '//other.example/' }),
    /same-origin/
  );
});

void test('HTTP streams cancel the fetch before the response head arrives', async () => {
  let signal;
  const transport = createWebHttpTransport({
    origin,
    fetchImpl(_, init) {
      signal = init.signal;
      return new Promise((_, reject) =>
        signal.addEventListener('abort', () => reject(signal.reason))
      );
    },
  });
  const stream = transport.openStream({
    url: '/api/items',
    credentials: 'omit',
  });
  assert.equal(signal.aborted, false);
  stream.cancel();
  assert.equal(signal.aborted, true);
  await assert.rejects(stream.head);
  await assert.rejects(stream.read());
});

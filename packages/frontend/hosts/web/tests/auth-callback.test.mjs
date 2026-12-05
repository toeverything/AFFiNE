import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  createCallbackKeyPair,
  openCallback,
} from '../src/auth-callback-crypto.js';
import {
  callbackChannel,
  createAuthIntentBridge,
  deliverCallback,
  intentKey,
} from '../src/auth-intent.js';
import { runAuthTrampoline } from '../src/auth-trampoline.js';
import { createMemoryStorage } from './memory-idb.mjs';

const origin = 'https://example.com';

function windowForCallback(path, options = {}) {
  const win = new EventTarget();
  const url = new URL(path, origin);
  win.crypto = globalThis.crypto;
  win.location = {
    origin,
    pathname: url.pathname,
    search: url.search,
    replace(target) {
      win.navigation = target;
    },
  };
  win.history = {
    replaceState(_state, _title, target) {
      win.cleanPath = target;
    },
  };
  win.setTimeout = (callback, ms) => {
    assert.equal(ms, 750);
    win.deadline = callback;
    return 1;
  };
  win.clearTimeout = () => {
    win.deadline = null;
  };
  win.sessionStorage = createMemoryStorage();
  win.localStorage = createMemoryStorage();
  return Object.assign(win, options);
}

function createCallbackBus({ dropReceipt = false } = {}) {
  const channels = new Set();
  const seen = [];
  const receipt = Promise.withResolvers();
  class Channel {
    constructor(name) {
      assert.equal(name, callbackChannel);
      channels.add(this);
    }
    postMessage(data) {
      seen.push(structuredClone(data));
      if (data.type === 'received') {
        receipt.resolve(data);
        if (dropReceipt) return;
      }
      for (const peer of channels) {
        if (peer !== this)
          queueMicrotask(() =>
            peer.onmessage?.({ data: structuredClone(data) })
          );
      }
    }
    close() {
      channels.delete(this);
    }
  }
  return { Channel, seen, received: receipt.promise };
}

void test('a broadcast callback uses a non-exportable private key and only the waiting tab can open the raw frame', async () => {
  const { Channel, seen } = createCallbackBus();
  const localStorage = createMemoryStorage();
  const sender = windowForCallback('/oauth/callback', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const receiver = windowForCallback('/', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const hint = { kind: 'oauth', state: 'waiting' };
  const payload = {
    ...hint,
    callbackId: 'callback-one',
    code: 'unique-code',
    token: 'unique-token',
  };
  const delivered = [];
  const bridge = createAuthIntentBridge(receiver);
  assert.equal(typeof (await bridge.registerFlow(hint)), 'function');
  const outsider = await createCallbackKeyPair(crypto.subtle);
  const publicKeyJwk = await crypto.subtle.exportKey('jwk', outsider.publicKey);
  const observer = new Channel(callbackChannel);
  observer.onmessage = ({ data }) => {
    if (data.type === 'offer') {
      observer.postMessage({
        type: 'accept',
        id: data.id,
        receiver: data.flowKey,
        publicKeyJwk,
      });
    }
  };
  const stop = bridge.listen(
    offer => offer.state === 'waiting',
    data => delivered.push(data)
  );
  try {
    assert.equal(await deliverCallback(sender, hint, payload), 'channel');
    assert.deepEqual(delivered, [payload]);
    assert.doesNotMatch(
      JSON.stringify(seen),
      /unique-code|unique-token|"payload"/
    );
    const frame = seen.find(message => message.type === 'callback');
    assert.ok(frame.ciphertext instanceof ArrayBuffer);
    assert.ok(frame.ciphertext.byteLength > 16);
    assert.deepEqual(
      seen.find(message => message.type === 'accept').publicKeyJwk,
      publicKeyJwk
    );
    assert.equal(outsider.privateKey.extractable, false);
    await assert.rejects(
      openCallback(crypto.subtle, outsider.privateKey, frame),
      { name: 'OperationError' }
    );
  } finally {
    stop();
    observer.close();
    sender.deadline?.();
  }
});

void test('an external callback leaves the trampoline after a receipt or unavailable session storage', async () => {
  const { Channel } = createCallbackBus();
  const localStorage = createMemoryStorage();
  const receiver = windowForCallback('/', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const bridge = createAuthIntentBridge(receiver);
  const stop = bridge.listen(
    () => true,
    () => {}
  );
  try {
    for (const closable of [false, true]) {
      assert.equal(
        typeof (await bridge.registerFlow({ kind: 'magic-link' })),
        'function'
      );
      const win = windowForCallback('/magic-link?token=delivered', {
        BroadcastChannel: Channel,
        localStorage,
        close() {
          this.closeCalled = true;
          this.closed = closable;
        },
      });
      await runAuthTrampoline(win, '/');
      assert.equal(win.closeCalled, true);
      assert.equal(win.navigation, closable ? undefined : '/');
      assert.equal(win.sessionStorage.getItem(intentKey), null);
    }
  } finally {
    stop();
  }
  const restricted = windowForCallback('/magic-link?token=not-stored', {
    sessionStorage: {
      setItem() {
        throw new DOMException('Storage denied', 'SecurityError');
      },
    },
  });
  await runAuthTrampoline(restricted, '/');
  assert.equal(restricted.navigation, '/');
  const unknown = windowForCallback('/auth-callback.html?token=remove#remove');
  await runAuthTrampoline(unknown, '/');
  assert.equal(unknown.cleanPath, '/');
  assert.equal(unknown.navigation, '/');
});

void test('the fallback shell drops a callback consumed by another tab when its receipt arrives too late', async () => {
  const { Channel, seen, received } = createCallbackBus({ dropReceipt: true });
  const localStorage = createMemoryStorage();
  const sender = windowForCallback('/magic-link?token=one-use', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const receiver = windowForCallback('/', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const consumed = Promise.withResolvers();
  const bridge = createAuthIntentBridge(receiver);
  await bridge.registerFlow({ kind: 'magic-link' });
  const stop = bridge.listen(() => true, consumed.resolve);
  try {
    const completion = runAuthTrampoline(sender, '/');
    const callback = await consumed.promise;
    assert.equal(callback.token, 'one-use');
    assert.equal(
      callback.callbackId,
      seen.find(frame => frame.type === 'offer').id
    );
    await received;
    sender.deadline();
    await completion;
    assert.equal(sender.navigation, '/');
    assert.equal(
      JSON.parse(sender.sessionStorage.getItem(intentKey)).payload.callbackId,
      callback.callbackId
    );
    assert.equal(createAuthIntentBridge(sender).takeIntent(), null);
  } finally {
    stop();
    sender.deadline?.();
  }
});

void test('a waiting tab that leaves after accepting cannot suppress the local callback intent', async () => {
  const localStorage = createMemoryStorage();
  const waiting = createAuthIntentBridge(
    windowForCallback('/', { localStorage })
  );
  const cancel = await waiting.registerFlow({ kind: 'magic-link' });
  const publicKeyJwk = JSON.parse(
    localStorage.getItem(localStorage.key(0))
  ).publicKeyJwk;
  const sent = Promise.withResolvers();
  class LeavingChannel {
    postMessage(message) {
      if (message.type === 'offer') {
        this.onmessage({
          data: {
            type: 'accept',
            id: message.id,
            receiver: message.flowKey,
            publicKeyJwk,
          },
        });
      } else {
        assert.equal(message.type, 'callback');
        sent.resolve(message);
      }
    }
    close() {}
  }
  const win = windowForCallback('/magic-link?token=retry-me&client=web', {
    BroadcastChannel: LeavingChannel,
    localStorage,
  });
  const completion = runAuthTrampoline(win, '/');
  const frame = await sent.promise;
  assert.ok(frame.ciphertext instanceof ArrayBuffer);
  assert.equal(win.cleanPath, '/magic-link');
  assert.equal(win.sessionStorage.getItem(intentKey), null);
  win.deadline();
  await completion;
  assert.equal(win.navigation, '/');
  const bridge = createAuthIntentBridge(win);
  assert.equal(bridge.takeIntent().token, 'retry-me');
  assert.equal(bridge.takeIntent(), null);
  cancel();
});

void test('missing Web Crypto skips broadcast and retains the local sign-in intent', async () => {
  const win = windowForCallback('/oauth/callback?code=retry-me', {
    crypto: {},
    BroadcastChannel: class {
      constructor() {
        assert.fail('A broadcast channel must not open without Web Crypto');
      }
    },
  });
  await runAuthTrampoline(win, '/');
  assert.equal(win.navigation, '/');
  assert.equal(createAuthIntentBridge(win).takeIntent().code, 'retry-me');
});

void test('local callback intents preserve the client and allow only approved open-app URLs', async () => {
  for (const [target, expected] of [
    [
      'affine://authentication?method=magic-link',
      'affine://authentication?method=magic-link',
    ],
    ['affine-canary://authentication', 'affine-canary://authentication'],
    ['affine-beta://authentication', 'affine-beta://authentication'],
    ['affine-dev://authentication', 'affine-dev://authentication'],
    ['/workspace/space-a/doc-b', '/workspace/space-a/doc-b'],
    ['javascript:alert(1)', null],
    ['data:text/plain,test', null],
    ['https://other.example/workspace/space-a/doc-b', null],
  ]) {
    const search = new URLSearchParams({ client: 'affine-dev', url: target });
    const win = windowForCallback('/open-app/url?' + search);
    await runAuthTrampoline(win, '/');
    const intent = createAuthIntentBridge(win).takeIntent();
    assert.equal(intent.openAppUrl, expected);
    assert.equal(intent.client, 'affine-dev');
  }
  for (const client of ['web', 'affine', null]) {
    const search = new URLSearchParams({ token: 'magic' });
    if (client) search.set('client', client);
    const win = windowForCallback('/magic-link?' + search);
    await runAuthTrampoline(win, '/');
    const intent = createAuthIntentBridge(win).takeIntent();
    assert.equal(intent.kind, 'magic-link');
    assert.equal(intent.client, client);
    assert.equal(intent.openAppUrl, null);
  }
});

void test('a failed receiving callback leaves no receipt and remains available in the sender shell', async () => {
  const { Channel, seen } = createCallbackBus();
  const localStorage = createMemoryStorage();
  const sender = windowForCallback('/magic-link?token=retry-me', {
    BroadcastChannel: Channel,
    localStorage,
  });
  const receiver = createAuthIntentBridge(
    windowForCallback('/', { BroadcastChannel: Channel, localStorage })
  );
  const cancel = await receiver.registerFlow({ kind: 'magic-link' });
  const attempted = Promise.withResolvers();
  const stop = receiver.listen(
    () => true,
    async payload => {
      attempted.resolve(payload.callbackId);
      throw new Error('The shell failed to consume the callback');
    }
  );
  try {
    const completion = runAuthTrampoline(sender, '/');
    const id = await attempted.promise;
    sender.deadline();
    await completion;
    assert.equal(
      seen.some(message => message.type === 'received'),
      false
    );
    assert.equal(localStorage.getItem('affine:auth-receipt:' + id), null);
    assert.equal(createAuthIntentBridge(sender).takeIntent().token, 'retry-me');
  } finally {
    stop();
    cancel();
  }
});

void test('absent, expired, ambiguous, and unavailable flow registrations use local recovery', async () => {
  for (const condition of ['absent', 'expired', 'ambiguous', 'unavailable']) {
    const localStorage = createMemoryStorage();
    const win = windowForCallback(
      '/magic-link?token=local&email=alice%40example.com',
      {
        localStorage,
        BroadcastChannel: class {
          constructor() {
            assert.fail('Unbound broadcasts are disabled');
          }
        },
      }
    );
    const hint = { kind: 'magic-link', email: 'Alice@Example.com' };
    const first = createAuthIntentBridge(
      windowForCallback('/', { localStorage })
    );
    if (condition === 'ambiguous' || condition === 'expired')
      await first.registerFlow(hint);
    if (condition === 'ambiguous') {
      await createAuthIntentBridge(
        windowForCallback('/', { localStorage })
      ).registerFlow(hint);
    }
    if (condition === 'expired') {
      const key = localStorage.key(0);
      const flow = JSON.parse(localStorage.getItem(key));
      localStorage.setItem(key, JSON.stringify({ ...flow, expiresAt: 1 }));
    }
    if (condition === 'unavailable') {
      Object.defineProperty(win, 'localStorage', {
        get() {
          throw new DOMException('Unavailable', 'SecurityError');
        },
      });
    }
    await runAuthTrampoline(win, '/');
    assert.equal(win.navigation, '/', condition);
    assert.equal(
      createAuthIntentBridge(win).takeIntent().token,
      'local',
      condition
    );
  }
});

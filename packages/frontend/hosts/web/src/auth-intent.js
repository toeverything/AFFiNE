import {
  createCallbackKeyPair,
  openCallback,
  sealCallback,
} from './auth-callback-crypto.js';

export const callbackChannel = 'affine:auth-callback';
export const intentKey = 'affine:auth-intent';
export const intentTtlMs = 60_000;

export function authRoute(pathname) {
  const path = pathname.replace(/\/+$/, '');
  if (path === '/sign-in') return 'sign-in';
  if (path === '/oauth/callback') return 'oauth';
  if (path === '/oauth/login') return 'oauth-login';
  if (path === '/magic-link' || path === '/redirect-proxy')
    return path.slice(1);
  if (path === '/open-app' || path.startsWith('/open-app/')) return 'open-app';
  return null;
}

export function normalizeCallbackEmail(email) {
  return typeof email === 'string' ? email.trim().toLowerCase() : null;
}

export function safeRedirect(target, origin) {
  if (!target || /[\\\s]|%2f|%5c/i.test(target)) return null;
  try {
    const url = new URL(target, origin);
    if (url.origin !== origin || url.username || url.password) return null;
    if (
      url.pathname === '/' ||
      url.pathname === '/desktop/' ||
      /^\/workspace\/[\w-]+(?:\/[\w-]+)?\/?$/.test(url.pathname)
    ) {
      return url.pathname;
    }
  } catch {
    return null;
  }
  return null;
}

function safeOpenAppUrl(target, origin) {
  if (!target || /[\\\s]/.test(target)) return null;
  if (/^affine(?:-canary|-beta|-dev)?:\/\//i.test(target)) {
    try {
      const url = new URL(target);
      return url.hostname && !url.username && !url.password ? url.href : null;
    } catch {
      return null;
    }
  }
  return safeRedirect(target, origin);
}

export function readAuthNavigation(route, search, origin) {
  if (route !== 'sign-in' && route !== 'oauth-login') return null;
  const params = new URLSearchParams(search);
  const redirectUri = safeRedirect(params.get('redirect_uri'), origin);
  if (route === 'sign-in') {
    return {
      kind: route,
      redirectUri,
      email: params.get('email'),
      client: params.get('client'),
      error: params.get('error'),
    };
  }
  return {
    kind: route,
    provider: params.get('provider'),
    flow: params.get('flow'),
    client: params.get('client'),
    redirectUri,
  };
}

export function readAuthCallback(route, pathname, search, origin) {
  const params = new URLSearchParams(search);
  return {
    kind: route,
    code: params.get('code'),
    state: params.get('state'),
    provider: params.get('provider'),
    error: params.get('error'),
    email: params.get('email'),
    token: params.get('token'),
    client: params.get('client'),
    openAppUrl:
      pathname.replace(/\/+$/, '') === '/open-app/url'
        ? safeOpenAppUrl(params.get('url'), origin)
        : null,
    redirectUri: safeRedirect(params.get('redirect_uri'), origin),
  };
}

export function storeAuthIntent(win, payload) {
  const intent = { expiresAt: Date.now() + intentTtlMs, payload };
  try {
    win.sessionStorage.setItem(intentKey, JSON.stringify(intent));
    return null;
  } catch {
    return intent;
  }
}

const flowPrefix = 'affine:auth-flow:';
const flowTtlMs = 10 * 60_000;

function flowLocator({ kind, state, email }) {
  return (
    flowPrefix +
    encodeURIComponent(
      JSON.stringify([kind, state ?? null, normalizeCallbackEmail(email)])
    ) +
    ':'
  );
}

function parseHistoryRecord(raw) {
  try {
    return JSON.parse(raw);
  } catch {
    return undefined;
  }
}

function findRegisteredFlow(win, hint) {
  try {
    const storage = win.localStorage;
    const locator = flowLocator(hint);
    let match = null;
    for (let index = storage.length - 1; index >= 0; index--) {
      const key = storage.key(index);
      if (!key?.startsWith(locator)) continue;
      const flow = parseHistoryRecord(storage.getItem(key));
      if (flow === undefined) return null;
      if (
        !flow?.publicKeyJwk ||
        !(flow.expiresAt > Date.now()) ||
        flowLocator(flow) !== locator
      )
        continue;
      if (match) return null;
      match = { key, publicKeyJwk: flow.publicKeyJwk };
    }
    return match;
  } catch {
    return null;
  }
}

function matchesPublicKey(expected, offered) {
  return Boolean(
    offered &&
    ['kty', 'crv', 'x', 'y'].every(
      field =>
        typeof expected[field] === 'string' &&
        expected[field] === offered[field]
    )
  );
}

const receiptPrefix = 'affine:auth-receipt:';
const offerTtlMs = 750;
const receiptPollMs = 50;

function loadReceipt(storage, key) {
  const record = JSON.parse(storage.getItem(key));
  return typeof record === 'number'
    ? { state: 'done', expiresAt: record }
    : record;
}

function readReceipt(storage, key) {
  const record = loadReceipt(storage, key);
  return record?.expiresAt > Date.now() ? record : null;
}

function writeReceipt(storage, key, state, owner) {
  storage.setItem(
    key,
    JSON.stringify({ state, owner, expiresAt: Date.now() + intentTtlMs })
  );
}

function pruneReceipt(storage, key, locks) {
  if (!locks) {
    storage.removeItem(key);
    return;
  }
  void locks
    .request(key, { ifAvailable: true }, lock => {
      if (lock && !readReceipt(storage, key)) storage.removeItem(key);
    })
    .catch(() => {});
}

function pruneReceipts(storage, locks) {
  try {
    for (let index = storage.length - 1; index >= 0; index--) {
      const key = storage.key(index);
      if (!key?.startsWith(receiptPrefix)) continue;
      const record = parseHistoryRecord(storage.getItem(key));
      if (record === undefined) continue;
      const expiresAt = typeof record === 'number' ? record : record?.expiresAt;
      if (!(expiresAt > Date.now())) pruneReceipt(storage, key, locks);
    }
  } catch {
    // Storage can become unavailable during cleanup.
  }
}

/** Offer a callback without sending its one-time credential to other tabs. */
export function deliverCallback(win, hint, payload) {
  return new Promise(resolve => {
    const opener = win.opener;
    let sameOriginOpener = false;
    try {
      sameOriginOpener = opener?.location.origin === win.location.origin;
    } catch {
      // A cross-origin opener cannot receive a callback.
    }
    const locks = win.navigator?.locks;
    if (!win.crypto?.randomUUID || !locks) {
      resolve(false);
      return;
    }
    const registered = !sameOriginOpener && findRegisteredFlow(win, hint);
    const channel =
      registered && win.crypto.subtle && win.BroadcastChannel
        ? new win.BroadcastChannel(callbackChannel)
        : null;
    if (!channel && !sameOriginOpener) {
      resolve(false);
      return;
    }
    const id = payload.callbackId ?? win.crypto.randomUUID();
    const key = receiptPrefix + id;
    const acceptUntil = Date.now() + offerTtlMs;
    const waitUntil = acceptUntil + intentTtlMs;
    let selected = null;
    let finished = false;
    let deadline;
    const finish = delivered => {
      if (finished) return;
      finished = true;
      win.clearTimeout(deadline);
      win.removeEventListener('message', onMessage);
      channel?.close();
      resolve(delivered);
    };
    const receive = (message, reply, fromOpener) => {
      if (finished || message?.id !== id) return;
      if (
        !selected &&
        message.type === 'accept' &&
        typeof message.receiver === 'string' &&
        (fromOpener ||
          (message.receiver === registered.key &&
            matchesPublicKey(registered.publicKeyJwk, message.publicKeyJwk)))
      ) {
        const receipt = win.crypto.randomUUID();
        selected = { receiver: message.receiver, fromOpener, receipt };
        const frame = { type: 'callback', id, receiver: message.receiver };
        const contents = {
          payload: { ...payload, callbackId: id },
          receipt,
          acceptUntil,
        };
        if (fromOpener) {
          reply({ ...frame, ...contents });
        } else {
          const current = findRegisteredFlow(win, hint);
          if (
            current?.key !== registered.key ||
            !matchesPublicKey(registered.publicKeyJwk, current.publicKeyJwk)
          ) {
            finish(false);
            return;
          }
          void sealCallback(
            win.crypto,
            frame,
            registered.publicKeyJwk,
            contents
          )
            .then(sealed => {
              if (!finished) reply(sealed);
            })
            .catch(() => finish(false));
        }
      } else if (
        message.type === 'received' &&
        selected?.receiver === message.receiver &&
        selected.fromOpener === fromOpener &&
        message.receipt === selected.receipt
      ) {
        completeDelivery();
      }
    };
    const onMessage = event => {
      if (
        opener &&
        event.source === opener &&
        event.origin === win.location.origin
      ) {
        receive(
          event.data,
          data => opener.postMessage(data, event.origin),
          true
        );
      }
    };
    const completeDelivery = () => {
      finish(sameOriginOpener ? 'opener' : 'channel');
      if (sameOriginOpener) win.close();
    };
    const checkReceipt = () => {
      void locks
        .request(key, { ifAvailable: true }, lock => {
          if (finished) return;
          const receipt = readReceipt(win.localStorage, key);
          if (receipt?.state === 'done') {
            completeDelivery();
          } else if (
            (!lock || receipt?.state === 'inflight') &&
            Date.now() < waitUntil
          ) {
            deadline = win.setTimeout(checkReceipt, receiptPollMs);
          } else {
            // Keep a local intent while the receiver holds the lock.
            finish(lock ? false : 'pending');
          }
        })
        .catch(() => finish(false));
    };
    deadline = win.setTimeout(checkReceipt, offerTtlMs);
    const offer = {
      type: 'offer',
      id,
      hint,
      ...(channel ? { flowKey: registered.key } : {}),
    };
    win.addEventListener('message', onMessage);
    if (channel) {
      channel.onmessage = ({ data }) =>
        receive(data, message => channel.postMessage(message), false);
      channel.postMessage(offer);
    }
    if (sameOriginOpener) opener.postMessage(offer, win.location.origin);
  });
}

export function createAuthIntentBridge(win, initialIntent = null) {
  let pending = initialIntent;
  const discardIntent = () => {
    pending = null;
    try {
      win.sessionStorage.removeItem(intentKey);
    } catch {
      // A browser can disable session storage.
    }
  };
  const flows = new Map();
  const removeFlow = key => {
    flows.delete(key);
    try {
      win.localStorage.removeItem(key);
    } catch {
      // The registration expires if storage is unavailable.
    }
  };
  return {
    takeIntent() {
      let intent = pending;
      if (!intent) {
        try {
          intent = JSON.parse(win.sessionStorage.getItem(intentKey));
        } catch {
          // A browser can disable session storage.
        }
      }
      if (!intent?.payload || !(intent.expiresAt > Date.now())) {
        discardIntent();
        return null;
      }
      const { callbackId } = intent.payload;
      if (callbackId) {
        try {
          const storage = win.localStorage;
          const locks = win.navigator?.locks;
          const key = receiptPrefix + callbackId;
          let receipt;
          try {
            receipt = loadReceipt(storage, key);
          } catch (error) {
            if (error instanceof SyntaxError) return null;
            throw error;
          }
          if (receipt?.state === 'inflight') {
            if (receipt.expiresAt > Date.now()) return null;
            if (locks) {
              // A suspended receiver can still own an expired lease.
              pruneReceipt(storage, key, locks);
              return null;
            }
          }
          if (receipt?.state === 'done' && receipt.expiresAt > Date.now()) {
            discardIntent();
            return null;
          }
          writeReceipt(storage, key, 'done', 'local');
          pruneReceipts(storage, locks);
        } catch {
          // A restricted tab can still consume its local intent.
        }
      }
      discardIntent();
      return intent.payload;
    },
    /** Register before launching the flow. Call the returned function to cancel it. */
    async registerFlow(hint) {
      const crypto = win.crypto;
      if (!crypto?.subtle || !crypto.randomUUID || !win.navigator?.locks)
        return null;
      try {
        const storage = win.localStorage;
        const now = Date.now();
        for (let index = storage.length - 1; index >= 0; index--) {
          const key = storage.key(index);
          if (!key?.startsWith(flowPrefix)) continue;
          const flow = parseHistoryRecord(storage.getItem(key));
          if (flow === undefined) continue;
          if (flow?.expiresAt > now) continue;
          removeFlow(key);
        }
        const pair = await createCallbackKeyPair(crypto.subtle);
        const publicKeyJwk = await crypto.subtle.exportKey(
          'jwk',
          pair.publicKey
        );
        const key = flowLocator(hint) + crypto.randomUUID();
        const record = {
          kind: hint.kind,
          state: hint.state ?? null,
          email: normalizeCallbackEmail(hint.email),
          publicKeyJwk,
          expiresAt: Date.now() + flowTtlMs,
        };
        storage.setItem(key, JSON.stringify(record));
        flows.set(key, { ...record, privateKey: pair.privateKey });
        return () => removeFlow(key);
      } catch {
        return null;
      }
    },
    listen(accepts, onCallback) {
      const locks = win.navigator?.locks;
      if (!win.crypto?.randomUUID || !locks) return () => {};
      const receiver = win.crypto.randomUUID();
      const offers = new Map();
      const { subtle } = win.crypto;
      const channel =
        subtle && win.BroadcastChannel
          ? new win.BroadcastChannel(callbackChannel)
          : null;
      let active = true;
      const receive = async (message, reply, source) => {
        const now = Date.now();
        for (const [id, offer] of offers) {
          if (offer.expiresAt <= now) offers.delete(id);
        }
        if (
          message?.type === 'offer' &&
          typeof message.id === 'string' &&
          typeof message.hint?.kind === 'string' &&
          accepts(message.hint)
        ) {
          const flow = source === channel ? flows.get(message.flowKey) : null;
          if (
            source === channel &&
            (!flow ||
              flow.expiresAt <= now ||
              flowLocator(flow) !== flowLocator(message.hint))
          )
            return;
          offers.set(message.id, {
            source,
            hint: message.hint,
            expiresAt: now + intentTtlMs,
            flow,
            flowKey: message.flowKey,
          });
          const accept = {
            type: 'accept',
            id: message.id,
            receiver: flow ? message.flowKey : receiver,
          };
          reply(flow ? { ...accept, publicKeyJwk: flow.publicKeyJwk } : accept);
        } else if (message?.type === 'callback') {
          const offer = offers.get(message.id);
          if (
            !offer ||
            offer.source !== source ||
            message.receiver !== (offer.flow ? offer.flowKey : receiver)
          )
            return;
          let contents;
          try {
            contents =
              source === channel
                ? await openCallback(subtle, offer.flow.privateKey, message)
                : message;
          } catch {
            return;
          }
          const { payload, receipt, acceptUntil } = contents ?? {};
          if (
            !active ||
            offers.get(message.id) !== offer ||
            offer.expiresAt <= Date.now() ||
            (offer.flow && flows.get(offer.flowKey) !== offer.flow) ||
            typeof receipt !== 'string' ||
            !Number.isFinite(acceptUntil) ||
            payload?.callbackId !== message.id ||
            payload?.kind !== offer.hint.kind ||
            payload.state !== offer.hint.state ||
            normalizeCallbackEmail(payload.email) !== (offer.hint.email ?? null)
          )
            return;
          offers.delete(message.id);
          const key = receiptPrefix + message.id;
          try {
            const consumed = await locks.request(key, async () => {
              // The sender can recover after this time, even if decryption runs late.
              if (
                !active ||
                Date.now() >= acceptUntil ||
                (offer.flow && flows.get(offer.flowKey) !== offer.flow)
              )
                return false;
              const storage = win.localStorage;
              if (readReceipt(storage, key)) return false;
              writeReceipt(storage, key, 'inflight', receiver);
              pruneReceipts(storage, locks);
              const heartbeat = win.setInterval(() => {
                try {
                  writeReceipt(storage, key, 'inflight', receiver);
                } catch {
                  // The Web Lock still protects the callback.
                }
              }, intentTtlMs / 2);
              try {
                await onCallback(payload);
              } catch (error) {
                if (loadReceipt(storage, key)?.owner === receiver)
                  storage.removeItem(key);
                throw error;
              } finally {
                win.clearInterval(heartbeat);
              }
              writeReceipt(storage, key, 'done', receiver);
              return true;
            });
            if (!consumed) return;
          } catch {
            return;
          }
          if (offer.flow) removeFlow(offer.flowKey);
          if (active)
            reply({
              type: 'received',
              id: message.id,
              receiver: message.receiver,
              receipt,
            });
        }
      };
      const onMessage = event => {
        if (event.origin === win.location.origin && event.source) {
          void receive(
            event.data,
            data => event.source.postMessage(data, event.origin),
            event.source
          );
        }
      };
      if (channel)
        channel.onmessage = ({ data }) =>
          void receive(data, message => channel.postMessage(message), channel);
      win.addEventListener('message', onMessage);
      return () => {
        active = false;
        channel?.close();
        offers.clear();
        win.removeEventListener('message', onMessage);
      };
    },
  };
}

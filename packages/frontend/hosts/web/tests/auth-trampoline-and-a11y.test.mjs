import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

import { createA11yTree } from '../src/a11y.js';
import { mountTurnstile, prepareWebAuth } from '../src/auth-host.js';
import { intentKey, safeRedirect } from '../src/auth-intent.js';
import { runAuthTrampoline } from '../src/auth-trampoline.js';
import { bootWebHost } from '../src/host.js';
import { createMemoryStorage } from './memory-idb.mjs';

function createMockElement(tag = 'div') {
  const attrs = new Map();
  const children = [];
  const listeners = new Map();
  const el = {
    tag,
    tabIndex: 0,
    readOnly: false,
    inert: false,
    hidden: false,
    focused: false,
    removed: false,
    value: '',
    textContent: '',
    innerHTML: '',
    style: {},
    dataset: {},
    children,
    listeners,
    setAttribute(name, value) {
      attrs.set(name, String(value));
    },
    getAttribute(name) {
      return attrs.has(name) ? attrs.get(name) : null;
    },
    removeAttribute(name) {
      attrs.delete(name);
    },
    addEventListener(type, fn) {
      listeners.set(type, fn);
    },
    removeEventListener(type) {
      listeners.delete(type);
    },
    append(child) {
      children.push(child);
    },
    remove() {
      el.removed = true;
    },
    focus() {
      el.focused = true;
      listeners.get('focus')?.({});
    },
    blur() {
      el.focused = false;
    },
  };
  return el;
}

void test('a11y tree enforces inert + tabindex exclusivity and mountSandboxedEmbed does not steal focus until activated', async () => {
  const root = createMockElement('div');
  const ime = createMockElement('textarea');
  const embedLayer = createMockElement('div');
  const doc = { createElement: tag => createMockElement(tag) };

  const a11y = createA11yTree({ doc, root, ime, embedLayer });
  const entry = a11y.getNode(a11y.defaultEntryId);
  assert.equal(root.inert, false);
  assert.equal(entry.getAttribute('tabindex'), '0');
  assert.equal(ime.tabIndex, -1);
  assert.equal(embedLayer.inert, true);

  // Focus IME: a11y becomes inert + child tabindex=-1; embed remains inert.
  a11y.setFocusOwner('ime');
  assert.equal(root.inert, true);
  assert.equal(entry.getAttribute('tabindex'), '-1');
  assert.equal(embedLayer.inert, true);
  assert.equal(ime.tabIndex, 0);
  assert.equal(ime.readOnly, false);

  // Focus embed: ime becomes readOnly + tabIndex=-1; a11y stays inert; embed active.
  a11y.setFocusOwner('embed');
  assert.equal(root.inert, true);
  assert.equal(embedLayer.inert, false);
  assert.equal(ime.readOnly, true);
  assert.equal(ime.tabIndex, -1);

  // Keyboard-reachable activateA11yEntry restores a11y inert=false + tabindex=0.
  assert.equal(a11y.activateA11yEntry(), true);
  assert.equal(root.inert, false);
  assert.equal(entry.getAttribute('tabindex'), '0');
  assert.equal(embedLayer.inert, true);

  // Returning to 'ime' or 'none' restores ime.readOnly = false.
  a11y.setFocusOwner('embed');
  a11y.setFocusOwner('ime');
  assert.equal(ime.readOnly, false);
  a11y.setFocusOwner('embed');
  a11y.setFocusOwner('none');
  assert.equal(ime.readOnly, false);

  // Wired through bootWebHost: mounting an embed must NOT steal IME focus until activated, and unmounting restores prior owner.
  const hostRoot = createMockElement('div');
  const hostIme = createMockElement('textarea');
  const hostEmbed = createMockElement('div');
  const host = await bootWebHost({
    win: {
      navigator: { gpu: {} },
      location: { href: 'https://app.affine.pro/', assign() {} },
    },
    doc: {
      createElement: tag => createMockElement(tag),
      getElementById(id) {
        if (id === 'a11y-tree') return hostRoot;
        if (id === 'ime') return hostIme;
        if (id === 'embed-layer') return hostEmbed;
        if (id === 'affine-build-manifest') {
          return {
            textContent: JSON.stringify({
              shellVersion: 'mobile-v1',
              buildHash: 'a11y-hash',
              appEntryJs: null,
              workers: {},
              fonts: {},
            }),
          };
        }
        return null;
      },
    },
  });

  assert.equal(host.focusImeInGesture({ inputMode: 'text' }), true);
  assert.equal(host.a11yTree.getFocusOwner(), 'ime');
  const embedCtrl = host.mountSandboxedEmbed({
    src: 'blob:https://app.affine.pro/embed-1',
  });
  // Mounting alone keeps IME focus & readOnly=false!
  assert.equal(host.a11yTree.getFocusOwner(), 'ime');
  assert.equal(hostIme.readOnly, false);
  assert.equal(embedCtrl.iframe.getAttribute('tabindex'), '-1');

  // Explicit activation transfers focus to embed; unmount restores IME!
  embedCtrl.activate();
  assert.equal(host.a11yTree.getFocusOwner(), 'embed');
  assert.equal(hostIme.readOnly, true);
  embedCtrl.unmount();
  assert.equal(host.a11yTree.getFocusOwner(), 'ime');
  assert.equal(hostIme.readOnly, false);

  host.dispose();
});

void test('callback routes remove URL secrets and preserve a one-use intent across reload', async () => {
  for (const [path, kind, field, value] of [
    ['/oauth/callback?code=one&state=two#private', 'oauth', 'code', 'one'],
    [
      '/magic-link?email=alice%40example.com&token=one',
      'magic-link',
      'email',
      'alice@example.com',
    ],
    ['/open-app/redeem?code=one', 'open-app', 'code', 'one'],
    [
      '/redirect-proxy?redirect_uri=%2Fworkspace%2Fexample',
      'redirect-proxy',
      'redirectUri',
      '/workspace/example',
    ],
  ]) {
    const win = new EventTarget();
    const origin = 'https://example.com';
    const url = new URL(path, origin);
    const events = [];
    const sessionStorage = createMemoryStorage();
    win.location = {
      origin,
      pathname: url.pathname,
      search: url.search,
      replace(target) {
        events.push('navigate');
        win.location.pathname = target;
      },
    };
    win.history = {
      replaceState: (_state, _title, target) => events.push(target),
    };
    win.crypto = globalThis.crypto;
    win.sessionStorage = {
      ...sessionStorage,
      setItem(key, data) {
        events.push('store');
        sessionStorage.setItem(key, data);
      },
    };
    win.setTimeout = () => 0;
    win.clearTimeout = () => {};
    await runAuthTrampoline(win, '/desktop/');
    assert.deepEqual(events, [
      kind === 'oauth' ? '/oauth/callback' : '/' + kind,
      'store',
      'navigate',
    ]);
    assert.equal(win.location.pathname, '/desktop/');
    assert.equal(prepareWebAuth(win, '/desktop/'), true);
    assert.ok(sessionStorage.getItem(intentKey));
    const beforeReload = win.__AFFINE_WEB_AUTH__;
    win.location.search = '';
    assert.equal(prepareWebAuth(win, '/desktop/'), true);
    assert.equal(win.__AFFINE_WEB_AUTH__.takeIntent()[field], value);
    assert.equal(sessionStorage.getItem(intentKey), null);
    assert.equal(win.__AFFINE_WEB_AUTH__.takeIntent(), null);
    assert.equal(beforeReload.takeIntent(), null);
  }
});

void test('direct sign-in cleans the URL and preserves its one-use fields across reload', () => {
  for (const shell of ['/', '/desktop/']) {
    for (const search of [
      '',
      '?client=affine&redirect_uri=%2Fworkspace%2Fdemo%2Fdoc-1&error=oauth_denied&email=alice%40example.com',
    ]) {
      const win = {
        location: {
          pathname: '/sign-in',
          search,
          origin: 'https://example.com',
        },
        sessionStorage: createMemoryStorage(),
        history: {
          replaceState(_state, _title, target) {
            assert.equal(target, shell);
            win.location.pathname = target;
            win.location.search = '';
          },
        },
      };
      assert.equal(prepareWebAuth(win, shell), true);
      assert.ok(win.sessionStorage.getItem(intentKey));
      assert.equal(prepareWebAuth(win, shell), true);
      assert.deepEqual(win.__AFFINE_WEB_AUTH__.takeIntent(), {
        kind: 'sign-in',
        redirectUri: search ? '/workspace/demo/doc-1' : null,
        email: search ? 'alice@example.com' : null,
        client: search ? 'affine' : null,
        error: search ? 'oauth_denied' : null,
      });
      assert.equal(win.__AFFINE_WEB_AUTH__.takeIntent(), null);
    }
  }
});

void test('redirect targets are limited to the same-origin application routes', () => {
  const origin = 'https://example.com';
  for (const target of [
    '//other.example/',
    'http://example.com/',
    'https://example.com:444/',
    'https://user@example.com/',
    '/\\other.example',
    '/workspace/a%2fb',
    '/workspace/a\tb',
    '/redirect-proxy',
  ]) {
    assert.equal(safeRedirect(target, origin), null, target);
  }
  assert.equal(
    safeRedirect('/workspace/a/b?token=discard#discard', origin),
    '/workspace/a/b'
  );
});

void test('mounted CAPTCHA requires the dedicated origin, exact frame and nonce, then removes the frame', () => {
  const win = new EventTarget();
  const source = {};
  const tokens = [];
  const layer = {
    inert: true,
    child: null,
    append(child) {
      this.child = child;
    },
  };
  const frame = {
    contentWindow: source,
    style: {},
    setAttribute(name, value) {
      this[name] = value;
    },
    remove() {
      layer.child = null;
    },
  };
  win.document = { getElementById: () => layer, createElement: () => frame };
  win.crypto = { randomUUID: () => 'nonce' };
  win.location = { origin: 'https://example.com' };
  const start = () =>
    mountTurnstile({
      win,
      sitekey: 'site-key',
      frameOrigin: 'https://captcha.example.net',
      onToken: token => tokens.push(token),
    });
  const emit = (sender, nonce, origin = 'https://captcha.example.net') => {
    const event = new Event('message');
    Object.assign(event, {
      source: sender,
      origin,
      data: { type: 'affine:turnstile', nonce, token: 'token' },
    });
    win.dispatchEvent(event);
  };
  assert.equal(layer.child, null);
  const dispose = start();
  assert.equal(layer.child, frame);
  assert.equal(frame.sandbox, 'allow-scripts allow-forms allow-same-origin');
  assert.equal(layer.inert, false);
  emit({}, 'nonce');
  emit(source, 'wrong');
  emit(source, 'nonce', win.location.origin);
  assert.deepEqual(tokens, []);
  emit(source, 'nonce');
  emit(source, 'nonce');
  assert.deepEqual(tokens, ['token']);
  assert.equal(layer.child, null);
  assert.equal(layer.inert, true);
  dispose();
  const cancel = start();
  cancel();
  emit(source, 'nonce');
  assert.deepEqual(tokens, ['token']);
  assert.equal(layer.child, null);
});

void test('CAPTCHA waits for a verified ready message and reports missing or failed frames once', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const win = new EventTarget();
  let child = null;
  const errors = [];
  const tokens = [];
  const layer = {
    inert: true,
    append(iframe) {
      child = iframe;
    },
  };
  const frame = Object.assign(new EventTarget(), {
    contentWindow: {},
    onload: null,
    style: {},
    setAttribute() {},
    remove() {
      child = null;
    },
  });
  frame.addEventListener('load', () => frame.onload?.());
  let mountLayer = null;
  win.document = {
    getElementById: () => mountLayer,
    createElement: () => frame,
  };
  win.crypto = { randomUUID: () => 'nonce' };
  win.location = { origin: 'https://example.com' };
  const start = () =>
    mountTurnstile({
      win,
      sitekey: 'site-key',
      frameOrigin: 'https://captcha.example.net',
      onToken: token => tokens.push(token),
      onError: error => errors.push(error),
    });
  const origin = 'https://captcha.example.net';
  const send = (result, overrides = {}) => {
    const event = new Event('message');
    Object.assign(event, {
      origin,
      source: frame.contentWindow,
      data: { type: 'affine:turnstile', nonce: 'nonce', ...result },
      ...overrides,
    });
    win.dispatchEvent(event);
  };

  start();
  start()();
  await Promise.resolve();
  assert.deepEqual(errors, ['missing-layer']);

  mountLayer = layer;
  start();
  const fail = frame.onerror;
  fail();
  fail();
  assert.equal(child, null);
  assert.equal(layer.inert, true);
  assert.equal(frame.onerror, null);
  assert.deepEqual(errors, ['missing-layer', 'load-failed']);

  start()();
  t.mock.timers.runAll();
  assert.equal(errors.length, 2);

  start();
  send({ ready: true });
  t.mock.timers.tick(60_001);
  assert.equal(child, frame);
  assert.equal(layer.inert, false);
  assert.equal(errors.length, 2);
  send({ token: 'fixture-token' });
  assert.deepEqual(tokens, ['fixture-token']);
  assert.equal(child, null);
  assert.equal(layer.inert, true);

  start();
  frame.dispatchEvent(new Event('load'));
  send({ ready: true }, { origin: win.location.origin });
  send({ ready: true }, { source: {} });
  send({ ready: true, type: 'other' });
  send({ ready: true, nonce: 'other' });
  t.mock.timers.tick(59_999);
  assert.equal(child, frame);
  t.mock.timers.tick(1);
  assert.equal(child, null);
  assert.equal(layer.inert, true);
  assert.equal(frame.onerror, null);
  t.mock.timers.tick(60_001);
  assert.deepEqual(errors, ['missing-layer', 'load-failed', 'timeout']);
});

void test('the CAPTCHA frame has an exact CSP hash and replies only to a canonical HTTP or HTTPS parent origin', () => {
  const html = readFileSync(
    new URL('../auth-captcha-frame.html', import.meta.url),
    'utf8'
  );
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
  const hash = createHash('sha256').update(script).digest('base64');
  assert.ok(html.includes(`script-src 'sha256-${hash}' `));
  for (const [parentOrigin, allowed] of [
    [null, false],
    ['*', false],
    ['https://example.com/path', false],
    ['https://alice@example.com', false],
    ['blob:https://example.com', false],
    ['https://example.com', true],
    ['http://localhost:1234', true],
  ]) {
    const params = new URLSearchParams({
      nonce: 'one',
      sitekey: 'fixture-key',
    });
    if (parentOrigin !== null) params.set('parentOrigin', parentOrigin);
    const window = {};
    const messages = [];
    let renders = 0;
    runInNewContext(script, {
      window,
      URL,
      URLSearchParams,
      location: { hash: '#' + params },
      parent: {
        postMessage: (message, origin) =>
          messages.push([origin, { ...message }]),
      },
      turnstile: {
        render(_selector, options) {
          renders++;
          window.complete = () => options.callback('fixture-token');
        },
      },
    });
    window.renderChallenge();
    assert.equal(renders, Number(allowed), parentOrigin);
    window.complete?.();
    assert.deepEqual(
      messages,
      allowed
        ? [
            [
              parentOrigin,
              { type: 'affine:turnstile', nonce: 'one', ready: true },
            ],
            [
              parentOrigin,
              {
                type: 'affine:turnstile',
                nonce: 'one',
                token: 'fixture-token',
              },
            ],
          ]
        : []
    );
  }
});

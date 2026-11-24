import {
  authRoute,
  createAuthIntentBridge,
  readAuthNavigation,
  storeAuthIntent,
} from './auth-intent.js';
import { runAuthTrampoline } from './auth-trampoline.js';

/** Runs before shell startup, before there are CRDT writes to flush. */
export function prepareWebAuth(win, shellPath) {
  const { pathname, search, origin } = win.location;
  const route = authRoute(pathname);
  const payload = readAuthNavigation(route, search, origin);
  if (route && !payload) {
    void runAuthTrampoline(win, shellPath);
    return false;
  }
  let intent = null;
  if (payload) {
    win.history.replaceState(null, '', shellPath);
    intent = storeAuthIntent(win, payload);
  }
  let cancelCaptcha;
  win.__AFFINE_WEB_AUTH__ = {
    ...createAuthIntentBridge(win, intent),
    mountCaptcha(options) {
      cancelCaptcha?.();
      cancelCaptcha = mountTurnstile({ ...options, win });
      return cancelCaptcha;
    },
  };
  return true;
}

export function parseCaptchaOrigin(value) {
  const url = new URL(value);
  const loopback = ['localhost', '127.0.0.1', '[::1]'].includes(url.hostname);
  if (
    (url.protocol !== 'https:' && !(url.protocol === 'http:' && loopback)) ||
    url.username ||
    url.password ||
    url.pathname !== '/' ||
    url.search ||
    url.hash
  )
    throw new TypeError('Expected a dedicated HTTPS CAPTCHA origin');
  return url;
}

const captchaLoadTimeoutMs = 60_000;

/** Mount the challenge frame when the auth coordinator supplies a site key. */
export function mountTurnstile({
  sitekey,
  action,
  onToken,
  onError,
  win = window,
  frameOrigin = win.document.documentElement.dataset.authCaptchaOrigin,
}) {
  if (typeof sitekey !== 'string' || !sitekey)
    throw new TypeError('Expected a Turnstile site key');
  const origin = parseCaptchaOrigin(frameOrigin);
  if (origin.hostname === new URL(win.location.origin).hostname) {
    throw new TypeError('Use a separate hostname for the CAPTCHA frame');
  }
  const layer = win.document.getElementById('embed-layer');
  if (!layer) {
    let canceled = false;
    queueMicrotask(() => {
      if (!canceled) onError?.('missing-layer');
    });
    return () => {
      canceled = true;
    };
  }
  const wasInert = layer.inert;
  const iframe = win.document.createElement('iframe');
  const nonce = win.crypto.randomUUID();
  const url = new URL('/auth-captcha-frame.html', origin);
  url.hash = new URLSearchParams({
    nonce,
    sitekey,
    parentOrigin: win.location.origin,
    ...(action ? { action } : {}),
  });
  iframe.title = 'Security check';
  iframe.referrerPolicy = 'no-referrer';
  iframe.setAttribute('sandbox', 'allow-scripts allow-forms allow-same-origin');
  iframe.src = url.href;
  Object.assign(iframe.style, {
    position: 'absolute',
    inset: '0',
    margin: 'auto',
    width: 'min(100%, 320px)',
    height: '150px',
    border: '0',
    pointerEvents: 'auto',
  });
  let disposed = false;
  const clearLoadDeadline = () => clearTimeout(deadline);
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    clearLoadDeadline();
    iframe.onerror = null;
    layer.inert = wasInert;
    win.removeEventListener('message', receive);
    iframe.remove();
  };
  const fail = error => {
    if (disposed) return;
    dispose();
    onError?.(error);
  };
  const receive = event => {
    const data = event.data;
    if (
      event.origin !== origin.origin ||
      event.source !== iframe.contentWindow ||
      data?.type !== 'affine:turnstile' ||
      data.nonce !== nonce
    )
      return;
    if (data.ready === true) {
      clearLoadDeadline();
      return;
    }
    dispose();
    if (typeof data.token === 'string' && data.token) onToken(data.token);
    else onError?.(data.error);
  };
  const deadline = setTimeout(() => fail('timeout'), captchaLoadTimeoutMs);
  iframe.onerror = () => fail('load-failed');
  win.addEventListener('message', receive);
  layer.inert = false;
  layer.append(iframe);
  return dispose;
}

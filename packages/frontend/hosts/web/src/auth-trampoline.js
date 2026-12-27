import {
  authRoute,
  deliverCallback,
  normalizeCallbackEmail,
  readAuthCallback,
  readAuthNavigation,
  storeAuthIntent,
} from './auth-intent.js';

export async function runAuthTrampoline(win, shellPath) {
  const { origin, pathname, search } = win.location;
  const route = authRoute(pathname);
  if (route) {
    const cleanPath = route === 'oauth' ? '/oauth/callback' : '/' + route;
    win.history.replaceState(null, '', cleanPath);
    const navigation = readAuthNavigation(route, search, origin);
    const payload =
      navigation ?? readAuthCallback(route, pathname, search, origin);
    payload.callbackId = win.crypto?.randomUUID?.() ?? null;
    const hint = {
      kind: route,
      state: payload.state,
      email: normalizeCallbackEmail(payload.email),
    };
    const delivery = !navigation && (await deliverCallback(win, hint, payload));
    if (delivery === 'opener') return;
    if (delivery === 'channel') {
      win.close();
      if (win.closed) return;
    } else {
      storeAuthIntent(win, payload);
    }
  } else {
    win.history.replaceState(null, '', shellPath);
  }
  win.location.replace(shellPath);
}

if (globalThis.document?.getElementById('auth-trampoline')) {
  const path =
    document.documentElement.dataset.shell ||
    (matchMedia('(pointer: coarse)').matches ? '/' : '/desktop/');
  void runAuthTrampoline(window, path);
}

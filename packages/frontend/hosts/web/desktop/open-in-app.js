/**
 * Web-only "Open links in desktop app" preference (`localStorage['global-state:open-link-mode']`)
 * and initial-load bootstrap matching AFFiNE Web 0.27.5 (`OpenInAppService.bootstrap()`).
 */

export const OPEN_LINK_MODE_KEY = 'global-state:open-link-mode';

/** @typedef {'always-ask' | 'open-in-web' | 'open-in-desktop-app'} OpenLinkMode */

export const OPEN_LINK_MODES = Object.freeze([
  'always-ask',
  'open-in-web',
  'open-in-desktop-app',
]);

/**
 * Reads the persisted Web link preference from `storage`, defaulting to `'always-ask'`.
 * Accepts JSON-encoded values written by 0.27.5 `GlobalState` as well as plain strings.
 *
 * @param {Pick<Storage, 'getItem'> | null | undefined} storage
 * @returns {OpenLinkMode}
 */
export function readOpenLinkMode(storage) {
  try {
    const raw = storage?.getItem(OPEN_LINK_MODE_KEY);
    if (raw == null) return 'always-ask';
    let value = raw;
    try {
      const parsed = JSON.parse(raw);
      if (typeof parsed === 'string') value = parsed;
    } catch {
      // Keep raw string when not JSON-encoded.
    }
    if (
      value === 'always-ask' ||
      value === 'open-in-web' ||
      value === 'open-in-desktop-app'
    ) {
      return value;
    }
  } catch {
    // Fall back to default when storage is unavailable.
  }
  return 'always-ask';
}

/**
 * Persists a validated `OpenLinkMode` as JSON into `storage`, matching 0.27.5 `GlobalState`.
 *
 * @param {Pick<Storage, 'setItem'> | null | undefined} storage
 * @param {OpenLinkMode} mode
 * @returns {boolean}
 */
export function writeOpenLinkMode(storage, mode) {
  if (!OPEN_LINK_MODES.includes(mode)) return false;
  try {
    storage?.setItem(OPEN_LINK_MODE_KEY, JSON.stringify(mode));
    return true;
  } catch {
    return false;
  }
}

/**
 * Extracts `{ workspaceId, docId }` when `url` is a same-origin AFFiNE workspace/doc/share link.
 *
 * @param {string} url
 * @param {string} origin
 * @returns {{ workspaceId: string, docId: string, parsed: URL } | null}
 */
export function parseAffineDocLink(url, origin) {
  if (!url || !origin) return null;
  let parsed;
  try {
    parsed = new URL(url, origin);
  } catch {
    return null;
  }
  if (parsed.origin !== origin) return null;
  const segments = parsed.pathname.split('/').filter(Boolean);
  if (
    (segments[0] === 'workspace' || segments[0] === 'share') &&
    segments.length >= 3
  ) {
    return { workspaceId: segments[1], docId: segments[2], parsed };
  }
  if (segments[0] === 'desktop' && segments.length === 1) {
    const workspaceId = parsed.searchParams.get('workspace');
    const docId = parsed.searchParams.get('doc');
    if (workspaceId && docId) {
      return { workspaceId, docId, parsed };
    }
  }
  return null;
}

const OFFICIAL_APP_SCHEMES = new Map([
  ['app.affine.pro', 'affine'],
  ['apple.getaffineapp.com', 'affine'],
  ['insider.affine.pro', 'affine-beta'],
  ['affine.fail', 'affine-canary'],
  ['fail.affine.fail', 'affine-canary'],
]);

/**
 * Resolves the desktop app URL scheme and self-hosted flag for a web deployment `origin`.
 *
 * @param {string | undefined} origin
 * @returns {{ scheme: string, selfHosted: boolean }}
 */
export function resolveDesktopAppTarget(origin) {
  if (!origin) return { scheme: 'affine', selfHosted: false };
  try {
    const host = new URL(origin).hostname.toLowerCase();
    const scheme = OFFICIAL_APP_SCHEMES.get(host);
    if (scheme) return { scheme, selfHosted: false };
    return { scheme: 'affine', selfHosted: true };
  } catch {
    return { scheme: 'affine', selfHosted: false };
  }
}

/**
 * Collects local workspace IDs from storage and caller-supplied IDs so `bootstrapOpenInApp`
 * skips local-only workspaces while never excluding cloud workspaces, matching
 * `getLocalWorkspaceIds()` in 0.27.5.
 *
 * @param {Pick<Storage, 'getItem'> | null | undefined} storage
 * @param {Iterable<string>} [extraIds]
 * @returns {Set<string>}
 */
function collectLocalWorkspaceIds(storage, extraIds = []) {
  const ids = new Set();
  for (const id of extraIds) {
    if (typeof id === 'string' && id && !id.startsWith('cloud:')) ids.add(id);
  }
  if (!storage) return ids;
  try {
    const registry = JSON.parse(
      storage.getItem('affine.desktop.workspaceRegistry') || '[]'
    );
    if (Array.isArray(registry)) {
      for (const entry of registry) {
        if (
          typeof entry?.id === 'string' &&
          entry.id &&
          !entry.id.startsWith('cloud:') &&
          entry.kind !== 'cloud' &&
          entry.flavour !== 'affine-cloud'
        ) {
          ids.add(entry.id);
        }
      }
    }
  } catch {
    // Ignore malformed workspace registry.
  }
  try {
    const legacy = JSON.parse(
      storage.getItem('affine-local-workspace') || '[]'
    );
    if (Array.isArray(legacy)) {
      for (const id of legacy) {
        if (typeof id === 'string' && id && !id.startsWith('cloud:')) {
          ids.add(id);
        }
      }
    }
  } catch {
    // Ignore malformed legacy workspace list.
  }
  return ids;
}

/**
 * Builds an `affine://` (or channel-specific) desktop deep link for a same-origin
 * AFFiNE workspace/document URL, matching `getOpenUrlInDesktopAppLink` in 0.27.5.
 *
 * @param {string} url
 * @param {{
 *   origin?: string,
 *   scheme?: string,
 *   newTab?: boolean,
 *   selfHosted?: boolean,
 * }} [options]
 * @returns {string | null}
 */
export function buildDesktopAppDeepLink(url, options = {}) {
  const {
    origin,
    scheme = 'affine',
    newTab = true,
    selfHosted = false,
  } = options;
  if (!scheme || !origin) return null;
  const link = parseAffineDocLink(url, origin);
  if (!link) return null;
  const params = new URLSearchParams(link.parsed.searchParams);
  if (newTab) {
    params.set('new-tab', '1');
  }
  if (selfHosted) {
    params.set('server', origin);
  }
  const query = params.toString();
  const suffix = query ? `?${query}` : '';
  return `${scheme}://${link.parsed.host}${link.parsed.pathname}${suffix}${link.parsed.hash}`;
}

/**
 * Mounts a minimal, CSP-safe DOM banner when `document` is available.
 *
 * @param {Document | null | undefined} doc
 * @param {{
 *   id: string,
 *   message: string,
 *   primaryLabel: string,
 *   secondaryLabel: string,
 *   showRemember: boolean,
 *   onPrimary: (remember: boolean) => void,
 *   onSecondary: (remember: boolean) => void,
 * }} spec
 */
function mountOpenInAppBanner(doc, spec) {
  if (!doc || typeof doc.createElement !== 'function' || !doc.body) {
    return null;
  }
  doc.getElementById?.(spec.id)?.remove?.();
  const root = doc.createElement('div');
  root.id = spec.id;
  root.setAttribute('role', 'region');
  root.setAttribute('aria-label', spec.message);
  root.style.cssText =
    'position:fixed;bottom:16px;right:16px;z-index:9999;max-width:340px;padding:12px 14px;' +
    'border-radius:10px;background:#1e1e1e;color:#f5f5f5;font:13px/1.4 system-ui,sans-serif;' +
    'box-shadow:0 8px 24px rgba(0,0,0,.28);display:flex;flex-direction:column;gap:8px;';

  const title = doc.createElement('div');
  title.textContent = spec.message;
  root.append(title);

  /** @type {HTMLInputElement | null} */
  let checkbox = null;
  if (spec.showRemember) {
    const label = doc.createElement('label');
    label.style.cssText =
      'display:flex;align-items:center;gap:6px;font-size:12px;opacity:.85;';
    checkbox = doc.createElement('input');
    checkbox.type = 'checkbox';
    checkbox.dataset.openInApp = 'remember';
    const text = doc.createElement('span');
    text.textContent = 'Remember my choice';
    label.append(checkbox, text);
    root.append(label);
  }

  const actions = doc.createElement('div');
  actions.style.cssText = 'display:flex;gap:8px;justify-content:flex-end;';

  const secondary = doc.createElement('button');
  secondary.type = 'button';
  secondary.textContent = spec.secondaryLabel;
  secondary.dataset.openInApp = 'web';
  secondary.style.cssText =
    'padding:5px 10px;border-radius:6px;border:1px solid rgba(255,255,255,.22);' +
    'background:transparent;color:inherit;cursor:pointer;';
  secondary.addEventListener('click', () => {
    spec.onSecondary(Boolean(checkbox?.checked));
  });

  const primary = doc.createElement('button');
  primary.type = 'button';
  primary.textContent = spec.primaryLabel;
  primary.dataset.openInApp = 'desktop';
  primary.style.cssText =
    'padding:5px 10px;border-radius:6px;border:none;background:#1e96eb;color:#fff;cursor:pointer;';
  primary.addEventListener('click', () => {
    spec.onPrimary(Boolean(checkbox?.checked));
  });

  actions.append(secondary, primary);
  root.append(actions);
  doc.body.append(root);
  return root;
}

/**
 * Initial-load Web desktop-app link bootstrap matching `OpenInAppService.bootstrap()` in 0.27.5.
 * Triggers only for non-local workspace/document/share deep links on the current origin.
 *
 * @param {{
 *   location?: { href?: string, origin?: string, assign?: (href: string) => void },
 *   localStorage?: Storage,
 *   document?: Document,
 * }} [env]
 * @param {{
 *   localWorkspaceIds?: Iterable<string>,
 *   scheme?: string,
 *   selfHosted?: boolean,
 * }} [options]
 */
export function bootstrapOpenInApp(env = globalThis, options = {}) {
  const href = env.location?.href;
  const origin = env.location?.origin;
  const link = href && origin ? parseAffineDocLink(href, origin) : null;
  if (!link) {
    return {
      action: 'none',
      mode: readOpenLinkMode(env.localStorage),
      desktopUrl: null,
    };
  }
  const localIds = collectLocalWorkspaceIds(
    env.localStorage,
    options.localWorkspaceIds
  );
  if (localIds.has(link.workspaceId)) {
    return {
      action: 'none',
      reason: 'local-workspace',
      mode: readOpenLinkMode(env.localStorage),
      desktopUrl: null,
    };
  }
  const mode = readOpenLinkMode(env.localStorage);
  if (mode === 'open-in-web') {
    return { action: 'web', mode, desktopUrl: null };
  }
  const desktopUrl = buildDesktopAppDeepLink(href, {
    origin,
    scheme: options.scheme,
    selfHosted: options.selfHosted,
  });
  if (!desktopUrl) {
    return { action: 'none', mode, desktopUrl: null };
  }

  const bannerId = 'affine-open-in-app-banner';
  const removeBanner = () => {
    env.document?.getElementById?.(bannerId)?.remove?.();
  };

  if (mode === 'open-in-desktop-app') {
    env.location?.assign?.(desktopUrl);
    const banner = mountOpenInAppBanner(env.document, {
      id: bannerId,
      message: 'Opening link in AFFiNE desktop app.',
      primaryLabel: 'Open in desktop app',
      secondaryLabel: 'Continue in browser',
      showRemember: false,
      onPrimary: () => {
        env.location?.assign?.(desktopUrl);
      },
      onSecondary: () => {
        removeBanner();
      },
    });
    return {
      action: 'desktop-app',
      mode,
      desktopUrl,
      banner,
      dismiss: removeBanner,
    };
  }

  const openInDesktop = (remember = false) => {
    if (remember) writeOpenLinkMode(env.localStorage, 'open-in-desktop-app');
    removeBanner();
    env.location?.assign?.(desktopUrl);
  };
  const continueInBrowser = (remember = false) => {
    if (remember) writeOpenLinkMode(env.localStorage, 'open-in-web');
    removeBanner();
  };
  const banner = mountOpenInAppBanner(env.document, {
    id: bannerId,
    message: 'Open this AFFiNE link in the desktop app?',
    primaryLabel: 'Open in desktop app',
    secondaryLabel: 'Continue in browser',
    showRemember: true,
    onPrimary: openInDesktop,
    onSecondary: continueInBrowser,
  });
  return {
    action: 'ask',
    mode,
    desktopUrl,
    banner,
    openInDesktop,
    continueInBrowser,
  };
}

// @ts-check

export const DESKTOP_THEME_KEY = 'affine:desktop:theme-preference';

/**
 * Exact inline theme initialization script embedded in `desktop/index.html`.
 * Matches `desktop/start.js` theme resolution priority:
 * `localStorage['affine:desktop:theme-preference']` ('light'|'dark'|'system')
 * > URL `?theme=light|dark` > `prefers-color-scheme: dark`.
 */
export const DESKTOP_THEME_INIT_SCRIPT =
  "\n      try {\n        var s, t, q, m;\n        try {\n          s = localStorage.getItem('affine:desktop:theme-preference');\n        } catch {}\n        t =\n          s === 'light' || s === 'dark' || s === 'system'\n            ? s\n            : ((q = new URLSearchParams(location.search).get('theme')),\n              q === 'light' || q === 'dark' ? q : 'system');\n        m =\n          t === 'system'\n            ? matchMedia('(prefers-color-scheme: dark)').matches\n              ? 'dark'\n              : 'light'\n            : t;\n        document.documentElement.dataset.theme = m;\n      } catch {}\n    ";

const UNHASHED_DESKTOP_MODULE_RE = /\/affine_desktop(?:_webgl)?\.js$/;

/**
 * Resolves the `.wasm` URL for a desktop wasm-bindgen JS module URL.
 *
 * Strictly follows three tiers so hashed releases whose JS hash differs from
 * their Wasm hash never guess a wrong `.wasm` filename:
 * 1. Explicit `manifest.wasm[variant]` URL when present.
 * 2. Unhashed local/smoke module paths ending in `/affine_desktop.js` or
 *    `/affine_desktop_webgl.js` -> matching `*_bg.wasm`.
 * 3. `null` for hashed module URLs without an explicit manifest `.wasm` URL,
 *    signaling the caller to invoke `wasm.default()` with no argument and keep
 *    the progress bar indeterminate.
 *
 * @param {string} moduleUrl
 * @param {Record<string, any> | null | undefined} manifest
 * @param {'webgpu' | 'webgl'} variant
 * @returns {string | null}
 */
export function resolveDesktopWasmUrl(moduleUrl, manifest, variant) {
  const fromManifest = manifest?.wasm?.[variant];
  if (typeof fromManifest === 'string' && fromManifest.length > 0) {
    return fromManifest;
  }
  if (
    typeof moduleUrl === 'string' &&
    UNHASHED_DESKTOP_MODULE_RE.test(moduleUrl)
  ) {
    return `${moduleUrl.slice(0, -3)}_bg.wasm`;
  }
  return null;
}

/**
 * Extracts a positive raw byte count for a given resource URL from a manifest
 * size map. Matches both exact keys and normalized pathnames.
 *
 * @param {Record<string, unknown> | null | undefined} rawBytesMap
 * @param {string} url
 * @returns {number | null}
 */
export function lookupManifestRawBytes(rawBytesMap, url) {
  if (!rawBytesMap || typeof rawBytesMap !== 'object') return null;
  const direct = rawBytesMap[url];
  if (typeof direct === 'number' && Number.isFinite(direct) && direct > 0) {
    return direct;
  }
  try {
    const pathname = new URL(url, 'http://localhost').pathname;
    const byPath = rawBytesMap[pathname];
    if (typeof byPath === 'number' && Number.isFinite(byPath) && byPath > 0) {
      return byPath;
    }
  } catch {
    // Ignore malformed URLs.
  }
  return null;
}

/**
 * Resolves the expected uncompressed byte count for the selected desktop Wasm
 * variant from `#affine-desktop-manifest`.
 *
 * @param {Record<string, any> | null | undefined} manifest
 * @param {'webgpu' | 'webgl'} variant
 * @returns {number | null}
 */
export function lookupWasmRawBytes(manifest, variant) {
  const raw = manifest?.wasmRawBytes;
  if (typeof raw === 'number' && Number.isFinite(raw) && raw > 0) {
    return raw;
  }
  const byVariant = raw?.[variant];
  if (
    typeof byVariant === 'number' &&
    Number.isFinite(byVariant) &&
    byVariant > 0
  ) {
    return byVariant;
  }
  return null;
}

/**
 * Checks whether an HTTP response is compressed (has a non-identity
 * `Content-Encoding` header).
 *
 * @param {{ headers?: { get?: (name: string) => string | null } }} response
 * @returns {boolean}
 */
export function isCompressedResponse(response) {
  const encoding = response?.headers?.get?.('content-encoding');
  if (!encoding) return false;
  const normalized = encoding.trim().toLowerCase();
  return normalized.length > 0 && normalized !== 'identity';
}

/**
 * Parses a positive integer `Content-Length` header value.
 *
 * @param {{ headers?: { get?: (name: string) => string | null } }} response
 * @returns {number | null}
 */
function parseContentLength(response) {
  const raw = response?.headers?.get?.('content-length');
  if (!raw) return null;
  const parsed = Number.parseInt(raw.trim(), 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

/**
 * Checks whether a response carries the `application/wasm` MIME type.
 *
 * @param {{ headers?: { get?: (name: string) => string | null } }} response
 * @returns {boolean}
 */
function hasWasmMimeType(response) {
  const type = response?.headers?.get?.('content-type');
  if (!type) return false;
  return type.split(';', 1)[0].trim().toLowerCase() === 'application/wasm';
}

/**
 * Creates a controller for the inline `#boot` loading overlay.
 *
 * Keeps percentage monotonic within an attempt, switches to an indeterminate
 * bar on fallback or whenever exact byte totals are unavailable or exceeded,
 * transitions to `"Starting..."` once downloads finish, fades out after two
 * `requestAnimationFrame` turns on graphics ready, and renders fatal startup
 * errors in place with `role="alert"`.
 *
 * @param {any} doc
 * @param {any} [win]
 */
export function createBootOverlay(doc, win = globalThis) {
  const getBoot = () => doc?.getElementById?.('boot') ?? null;
  const getMessage = () => doc?.getElementById?.('boot-message') ?? null;
  const getBar = () => getBoot()?.querySelector?.('.boot-progress') ?? null;
  const getFill = () =>
    getBoot()?.querySelector?.('.boot-progress-fill') ?? null;

  let maxPercent = 0;
  let dismissed = false;
  let dismissPromise = null;
  let state = 'loading';
  let fallbackIndeterminate = false;
  let lastProgressMode = null;
  let lastRenderedPercent = -1;
  let lastRenderedText = null;

  const prefersReducedMotion = () => {
    try {
      return Boolean(
        win?.matchMedia?.('(prefers-reduced-motion: reduce)')?.matches
      );
    } catch {
      return false;
    }
  };

  const applyScale = fraction => {
    const clamped = Math.max(0, Math.min(1, fraction));
    const fill = getFill();
    if (fill?.style) {
      fill.style.transform = `scaleX(${clamped})`;
    }
  };

  const renderIndeterminate = () => {
    const boot = getBoot();
    const message = getMessage();
    const bar = getBar();
    const fill = getFill();
    state = 'loading';
    if (lastProgressMode === 'indeterminate' && lastRenderedText === '') {
      return;
    }
    lastProgressMode = 'indeterminate';
    lastRenderedPercent = -1;
    lastRenderedText = '';
    if (boot?.dataset) {
      boot.dataset.state = 'loading';
      boot.dataset.progress = 'indeterminate';
    }
    if (fill?.style) {
      fill.style.transform = '';
    }
    bar?.removeAttribute?.('aria-valuenow');
    if (message) {
      message.textContent = '';
    }
  };

  return {
    getState() {
      return { state, maxPercent, dismissed, fallbackIndeterminate };
    },

    hideImmediate() {
      dismissed = true;
      state = 'hidden';
      const boot = getBoot();
      if (boot) {
        if (boot.dataset) boot.dataset.state = 'hidden';
        boot.remove?.();
      }
    },

    /**
     * Resets the overlay before starting a fallback attempt (for example
     * WebGPU -> WebGL2) so a previous 100% / `"Starting..."` state never
     * shows a fake `100%` while the fallback binary downloads.
     */
    beginFallback() {
      if (dismissed || state === 'error' || state === 'ready') return;
      maxPercent = 0;
      fallbackIndeterminate = true;
      lastProgressMode = null;
      lastRenderedPercent = -1;
      lastRenderedText = null;
      renderIndeterminate();
    },

    /**
     * @param {number} loadedBytes
     * @param {number} totalBytes
     * @param {{ indeterminate?: boolean }} [opts]
     */
    setProgress(loadedBytes, totalBytes, opts = {}) {
      if (dismissed || state === 'error' || state === 'ready') return;
      if (fallbackIndeterminate) {
        renderIndeterminate();
        return;
      }

      const invalidRatio =
        opts.indeterminate ||
        !Number.isFinite(totalBytes) ||
        totalBytes <= 0 ||
        !Number.isFinite(loadedBytes) ||
        loadedBytes < 0 ||
        loadedBytes > totalBytes;

      if (invalidRatio) {
        renderIndeterminate();
        return;
      }

      const rawPercent = Math.min(
        100,
        Math.max(0, Math.floor((loadedBytes / totalBytes) * 100))
      );
      if (rawPercent > maxPercent) {
        maxPercent = rawPercent;
      }
      state = 'loading';
      const nextText = `${maxPercent}%`;
      if (
        lastProgressMode === 'determinate' &&
        lastRenderedPercent === maxPercent &&
        lastRenderedText === nextText
      ) {
        return;
      }
      lastProgressMode = 'determinate';
      lastRenderedPercent = maxPercent;
      lastRenderedText = nextText;

      const boot = getBoot();
      const message = getMessage();
      const bar = getBar();
      if (boot?.dataset) {
        boot.dataset.state = 'loading';
        boot.dataset.progress = 'determinate';
      }
      applyScale(maxPercent / 100);
      bar?.setAttribute?.('aria-valuenow', String(maxPercent));
      if (message) {
        message.textContent = nextText;
      }
    },

    setStarting() {
      if (dismissed || state === 'error' || state === 'ready') return;
      fallbackIndeterminate = false;
      maxPercent = 100;
      state = 'starting';
      lastProgressMode = 'determinate';
      lastRenderedPercent = 100;
      lastRenderedText = 'Starting...';
      const boot = getBoot();
      const message = getMessage();
      const bar = getBar();
      if (boot?.dataset) {
        boot.dataset.state = 'starting';
        boot.dataset.progress = 'determinate';
      }
      applyScale(1);
      bar?.setAttribute?.('aria-valuenow', '100');
      if (message) {
        message.textContent = 'Starting...';
      }
    },

    dismissAfterFirstFrame() {
      if (dismissPromise) return dismissPromise;
      if (dismissed || state === 'error') {
        dismissPromise = Promise.resolve();
        return dismissPromise;
      }
      state = 'ready';
      const scheduleFrame = cb => {
        if (typeof win?.requestAnimationFrame === 'function') {
          win.requestAnimationFrame(cb);
        } else {
          queueMicrotask(cb);
        }
      };

      dismissPromise = new Promise(resolve => {
        scheduleFrame(() => {
          scheduleFrame(() => {
            if (dismissed || state === 'error') {
              resolve();
              return;
            }
            const boot = getBoot();
            if (!boot) {
              dismissed = true;
              resolve();
              return;
            }
            if (prefersReducedMotion()) {
              dismissed = true;
              boot.remove?.();
              resolve();
              return;
            }
            if (boot.dataset) {
              boot.dataset.state = 'ready';
            }
            let finished = false;
            let timer = null;
            const cleanup = () => {
              if (finished) return;
              finished = true;
              dismissed = true;
              if (timer !== null) {
                clearTimeout(timer);
                timer = null;
              }
              boot.removeEventListener?.('transitionend', onTransitionEnd);
              boot.remove?.();
              resolve();
            };
            const onTransitionEnd = event => {
              if (!event || event.target === boot) {
                cleanup();
              }
            };
            boot.addEventListener?.('transitionend', onTransitionEnd);
            timer = setTimeout(cleanup, 250);
          });
        });
      });
      return dismissPromise;
    },

    /**
     * Renders a fatal startup error inside `#boot` with `role="alert"`.
     * Returns `true` when `#boot` handled the notice, or `false` when the page
     * has no `#boot` overlay.
     *
     * @param {string} text
     * @returns {boolean}
     */
    showError(text) {
      state = 'error';
      const boot = getBoot();
      const message = getMessage();
      if (boot && message) {
        if (boot.dataset) {
          boot.dataset.state = 'error';
        }
        message.setAttribute?.('role', 'alert');
        message.textContent = text;
        return true;
      }
      return false;
    },
  };
}

/**
 * Tracks real byte download progress across one desktop startup attempt (the
 * selected Wasm binary plus the deduplicated desktop font list).
 *
 * Calling `cancel()` detaches this attempt from the overlay so a fallback
 * attempt (for example WebGPU -> WebGL2) starts cleanly without stale updates.
 *
 * @param {{
 *   overlay: ReturnType<typeof createBootOverlay>,
 *   resourceIds?: string[],
 *   expectedBytesById?: Record<string, number | null | undefined>,
 * }} options
 */
export function createDownloadTracker(options) {
  const { overlay, resourceIds = [], expectedBytesById = {} } = options;
  /**
   * @type {Map<string, { loaded: number, total: number | null, done: boolean, untrusted: boolean }>}
   */
  const resources = new Map();
  let canceled = false;
  let forceIndeterminate = false;

  for (const id of resourceIds) {
    const expected = expectedBytesById[id];
    const validExpected =
      typeof expected === 'number' && Number.isFinite(expected) && expected > 0
        ? expected
        : null;
    resources.set(id, {
      loaded: 0,
      total: validExpected,
      done: false,
      untrusted: false,
    });
  }

  const ensureEntry = id => {
    let entry = resources.get(id);
    if (!entry) {
      entry = { loaded: 0, total: null, done: false, untrusted: false };
      resources.set(id, entry);
    }
    return entry;
  };

  const emit = () => {
    if (canceled) return;
    let totalLoaded = 0;
    let totalExpected = 0;
    let hasUnknownTotal = forceIndeterminate;
    let allDone = resources.size > 0;

    for (const entry of resources.values()) {
      totalLoaded += entry.loaded;
      if (!entry.done) {
        allDone = false;
      }
      if (entry.untrusted || entry.total === null) {
        hasUnknownTotal = true;
      } else {
        totalExpected += entry.total;
        if (entry.loaded > entry.total) {
          hasUnknownTotal = true;
          forceIndeterminate = true;
        }
      }
    }

    if (allDone) {
      overlay.setStarting();
      return;
    }

    if (hasUnknownTotal || totalExpected <= 0 || totalLoaded > totalExpected) {
      if (totalExpected > 0 && totalLoaded > totalExpected) {
        forceIndeterminate = true;
      }
      overlay.setProgress(totalLoaded, 0, { indeterminate: true });
      return;
    }

    overlay.setProgress(totalLoaded, totalExpected, { indeterminate: false });
  };

  return {
    cancel() {
      canceled = true;
    },

    isCanceled() {
      return canceled;
    },

    /**
     * Marks a resource as indeterminate (for example when wasm-bindgen glue
     * loads its own hashed `.wasm` URL without an explicit manifest entry).
     *
     * @param {string} id
     */
    markIndeterminate(id) {
      if (canceled) return;
      const entry = ensureEntry(id);
      entry.total = null;
      entry.untrusted = true;
      forceIndeterminate = true;
      emit();
    },

    /**
     * Resolves the byte denominator for a resource once its HTTP response
     * headers arrive.
     *
     * @param {string} id
     * @param {{ headers?: { get?: (name: string) => string | null } }} response
     * @param {number | null} [expectedRawBytes]
     */
    onResponse(id, response, expectedRawBytes = null) {
      if (canceled) return;
      const entry = ensureEntry(id);
      const manifestTotal =
        typeof expectedRawBytes === 'number' &&
        Number.isFinite(expectedRawBytes) &&
        expectedRawBytes > 0
          ? expectedRawBytes
          : entry.total;

      if (manifestTotal !== null) {
        entry.total = manifestTotal;
      } else if (isCompressedResponse(response)) {
        // Compressed response without a trusted uncompressed denominator:
        // never divide decompressed stream bytes by compressed Content-Length.
        entry.total = null;
        entry.untrusted = true;
        forceIndeterminate = true;
      } else {
        const contentLength = parseContentLength(response);
        if (contentLength !== null) {
          entry.total = contentLength;
        } else {
          entry.total = null;
          entry.untrusted = true;
          forceIndeterminate = true;
        }
      }
      emit();
    },

    /**
     * @param {string} id
     * @param {number} deltaBytes
     */
    addBytes(id, deltaBytes) {
      if (canceled || !Number.isFinite(deltaBytes) || deltaBytes <= 0) return;
      const entry = ensureEntry(id);
      entry.loaded += deltaBytes;
      if (entry.total !== null && entry.loaded > entry.total) {
        entry.untrusted = true;
        forceIndeterminate = true;
      }
      emit();
    },

    /**
     * @param {string} id
     * @param {number} [finalBytes]
     */
    finish(id, finalBytes) {
      if (canceled) return;
      const entry = ensureEntry(id);
      const hasMoreBytes =
        typeof finalBytes === 'number' &&
        Number.isFinite(finalBytes) &&
        finalBytes >= 0 &&
        finalBytes > entry.loaded;
      if (entry.done && !hasMoreBytes) return;
      if (hasMoreBytes) {
        entry.loaded = finalBytes;
      }
      if (entry.total !== null && entry.loaded > entry.total) {
        entry.untrusted = true;
        forceIndeterminate = true;
      }
      entry.done = true;
      emit();
    },
  };
}

/**
 * Fetches a Wasm module once while counting decompressed bytes.
 *
 * When `TransformStream` is available, `response.body` is readable, and the
 * response has `Content-Type: application/wasm`, pipes the body through a
 * `TransformStream` and returns a clean `Response` (with `Content-Encoding` and
 * `Content-Length` stripped) so `WebAssembly.instantiateStreaming` stays active
 * without triggering a second fetch. Otherwise reads `arrayBuffer()` directly
 * before touching the body and returns `Uint8Array` bytes.
 *
 * @param {string} url
 * @param {{
 *   fetchImpl?: typeof fetch,
 *   tracker?: ReturnType<typeof createDownloadTracker>,
 *   expectedRawBytes?: number | null,
 *   resourceId?: string,
 * }} [options]
 * @returns {Promise<{ kind: 'response', input: Response } | { kind: 'bytes', input: Uint8Array }>}
 */
export async function fetchTrackedWasm(url, options = {}) {
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;
  const tracker = options.tracker ?? null;
  const resourceId = options.resourceId ?? `wasm:${url}`;
  const response = await fetchImpl(url);
  if (!response?.ok) {
    throw new Error(`Wasm ${url} returned HTTP ${response?.status ?? 0}`);
  }
  tracker?.onResponse(resourceId, response, options.expectedRawBytes ?? null);

  if (
    typeof TransformStream === 'function' &&
    response.body &&
    typeof response.body.pipeThrough === 'function' &&
    hasWasmMimeType(response)
  ) {
    const stream = response.body.pipeThrough(
      new TransformStream({
        transform(chunk, controller) {
          tracker?.addBytes(resourceId, chunk.byteLength);
          controller.enqueue(chunk);
        },
        flush() {
          tracker?.finish(resourceId);
        },
      })
    );
    const wrapped = new Response(stream, {
      status: response.status,
      statusText: response.statusText,
      headers: { 'Content-Type': 'application/wasm' },
    });
    return { kind: 'response', input: wrapped };
  }

  const buffer = await response.arrayBuffer();
  const bytes = new Uint8Array(buffer);
  tracker?.addBytes(resourceId, bytes.byteLength);
  tracker?.finish(resourceId, bytes.byteLength);
  return { kind: 'bytes', input: bytes };
}

/**
 * Fetches a font file once while reporting byte download progress through the
 * shared tracker.
 *
 * @param {string} url
 * @param {{
 *   fetchImpl?: typeof fetch,
 *   tracker?: ReturnType<typeof createDownloadTracker>,
 *   expectedRawBytes?: number | null,
 *   resourceId?: string,
 * }} [options]
 * @returns {Promise<Uint8Array>}
 */
export async function fetchTrackedFont(url, options = {}) {
  const fetchImpl = options.fetchImpl ?? globalThis.fetch;
  const tracker = options.tracker ?? null;
  const resourceId = options.resourceId ?? `font:${url}`;
  const response = await fetchImpl(url);
  if (!response?.ok) {
    throw new Error(`Font ${url} returned HTTP ${response?.status ?? 0}`);
  }
  tracker?.onResponse(resourceId, response, options.expectedRawBytes ?? null);

  if (
    tracker &&
    typeof TransformStream === 'function' &&
    response.body &&
    typeof response.body.pipeThrough === 'function'
  ) {
    const stream = response.body.pipeThrough(
      new TransformStream({
        transform(chunk, controller) {
          tracker.addBytes(resourceId, chunk.byteLength);
          controller.enqueue(chunk);
        },
        flush() {
          tracker.finish(resourceId);
        },
      })
    );
    const buffer = await new Response(stream).arrayBuffer();
    return new Uint8Array(buffer);
  }

  const buffer = await response.arrayBuffer();
  const bytes = new Uint8Array(buffer);
  tracker?.addBytes(resourceId, bytes.byteLength);
  tracker?.finish(resourceId, bytes.byteLength);
  return bytes;
}

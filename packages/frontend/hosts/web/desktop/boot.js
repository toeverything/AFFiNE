import { installPlaygroundPreviewBridge } from '../preview-workers.js';
import { prepareWebAuth } from '../src/auth-host.js';
import {
  createBootOverlay,
  createDownloadTracker,
  lookupManifestRawBytes,
  lookupWasmRawBytes,
  resolveDesktopWasmUrl,
} from '../src/boot-progress.js';
import { desktopFontUrls, flushDesktopOnHide, startDesktop } from './start.js';

const forceWebGlKey = 'affine:desktop:force-webgl';

async function supportsWebGpu() {
  if (new URLSearchParams(location.search).get('webgl') === '1') return false;
  try {
    if (window.sessionStorage?.getItem(forceWebGlKey) === '1') return false;
  } catch {
    // Continue when storage is unavailable.
  }
  try {
    const gpu = window.navigator?.gpu;
    return (
      typeof gpu?.requestAdapter === 'function' &&
      (await gpu.requestAdapter()) != null
    );
  } catch {
    return false;
  }
}

function waitForGraphics(mount, onReady) {
  return (...args) => {
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    return new Promise((resolve, reject) => {
      window.addEventListener(
        'ui:graphics-ready',
        event => {
          onReady?.();
          resolve(event);
        },
        options
      );
      window.addEventListener(
        'ui:graphics-failed',
        () =>
          reject(
            new Error(
              document.getElementById('ui-graphics-error')?.textContent ||
                'Browser graphics initialization failed.'
            )
          ),
        options
      );
      mount(...args);
    }).finally(() => listeners.abort());
  };
}

async function bootDesktop(bootOverlay) {
  const manifest = JSON.parse(
    document.getElementById('affine-desktop-manifest')?.textContent || '{}'
  );
  const workerAssets = {};
  for (const kind of ['math', 'pdf', 'mermaid', 'typst', 'search']) {
    const worker = manifest?.workers?.[kind];
    if (worker?.script) workerAssets[kind + 'Script'] = worker.script;
    if (worker?.wasm) workerAssets[kind + 'Wasm'] = worker.wasm;
  }
  if (Object.keys(workerAssets).length > 0) {
    window.__AFFINE_WORKER_ASSETS__ = {
      ...window.__AFFINE_WORKER_ASSETS__,
      ...workerAssets,
    };
  }

  if (typeof manifest?.i18n?.pools === 'string') {
    window.__AFFINE_I18N_POOLS__ = manifest.i18n.pools;
  }

  if (manifest?.illustrations && typeof manifest.illustrations === 'object') {
    window.__AFFINE_ILLUSTRATION_ASSETS__ = {
      ...window.__AFFINE_ILLUSTRATION_ASSETS__,
      ...manifest.illustrations,
    };
  }
  if (typeof manifest?.assetBaseUrl === 'string' && manifest.assetBaseUrl) {
    window.__AFFINE_ASSET_BASE_URL__ = manifest.assetBaseUrl;
  }
  if (typeof manifest?.onboarding === 'string' && manifest.onboarding) {
    window.__AFFINE_ONBOARDING_ZIP__ = manifest.onboarding;
  }

  const fontAssets = desktopFontUrls(
    manifest?.fonts,
    window.__AFFINE_FONT_ASSETS__
  );

  const startAttempt = async (wasm, moduleUrl, variant) => {
    const wasmUrl = resolveDesktopWasmUrl(moduleUrl, manifest, variant);
    const wasmResourceId = wasmUrl ? `wasm:${wasmUrl}` : `wasm:${variant}`;
    const wasmRawBytes = wasmUrl ? lookupWasmRawBytes(manifest, variant) : null;
    const fontRawBytes = manifest?.fontRawBytes ?? null;
    const expectedBytesById = {
      [wasmResourceId]: wasmRawBytes,
    };
    const resourceIds = [wasmResourceId];
    for (const fontUrl of fontAssets) {
      const id = `font:${fontUrl}`;
      resourceIds.push(id);
      expectedBytesById[id] = lookupManifestRawBytes(fontRawBytes, fontUrl);
    }
    const tracker = createDownloadTracker({
      overlay: bootOverlay,
      resourceIds,
      expectedBytesById,
    });
    if (!wasmUrl) {
      tracker.markIndeterminate(wasmResourceId);
    }
    let readyDismissed = false;
    try {
      installPlaygroundPreviewBridge(wasm, location.origin + '/');
      const entry = wasm.mount_web_desktop_host
        ? 'mount_web_desktop_host'
        : 'wasm_desktop_main';
      const store = await startDesktop(
        {
          ...wasm,
          [entry]: waitForGraphics(wasm[entry], () => {
            readyDismissed = true;
            void bootOverlay.dismissAfterFirstFrame();
          }),
        },
        fontAssets,
        location.search,
        matchMedia('(prefers-color-scheme: dark)').matches,
        window.__playgroundPreview,
        undefined,
        undefined,
        undefined,
        {
          wasmUrl,
          wasmResourceId,
          wasmRawBytes,
          fontRawBytes,
          tracker,
        }
      );
      if (!readyDismissed) {
        void bootOverlay.dismissAfterFirstFrame();
      }
      flushDesktopOnHide(wasm, store, window);
    } catch (error) {
      tracker.cancel();
      throw error;
    }
  };

  if (await supportsWebGpu()) {
    const existing = new Set(document.querySelectorAll('canvas'));
    try {
      await startAttempt(
        await import('/pkg/affine_desktop.js'),
        '/pkg/affine_desktop.js',
        'webgpu'
      );
      return;
    } catch (error) {
      console.warn('WebGPU failed. Start with WebGL2.', error);
      bootOverlay.beginFallback();
      for (const canvas of document.querySelectorAll('canvas')) {
        if (!existing.has(canvas)) canvas.remove();
      }
      document.getElementById('ui-graphics-error')?.remove();
      try {
        window.sessionStorage?.setItem(forceWebGlKey, '1');
      } catch {
        // Continue when storage is unavailable.
      }
    }
  }

  await startAttempt(
    await import('/pkg/affine_desktop_webgl.js'),
    '/pkg/affine_desktop_webgl.js',
    'webgl'
  );
}

const bootOverlay = createBootOverlay(document, window);
if (!prepareWebAuth(window, '/desktop/')) {
  bootOverlay.hideImmediate();
} else {
  await bootDesktop(bootOverlay).catch(error => {
    console.error(error);
    const text = `AFFiNE Desktop could not start: ${error?.message || String(error)}`;
    if (!bootOverlay.showError(text) && document.body?.append) {
      const notice = document.createElement('p');
      notice.setAttribute('role', 'alert');
      notice.textContent = text;
      document.body.append(notice);
    }
  });
}

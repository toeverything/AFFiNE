import { installPlaygroundPreviewBridge } from '../preview-workers.js';
import { prepareWebAuth } from '../src/auth-host.js';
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

function waitForGraphics(mount) {
  return (...args) => {
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    return new Promise((resolve, reject) => {
      window.addEventListener('ui:graphics-ready', resolve, options);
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

async function bootDesktop() {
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

  const fontAssets = desktopFontUrls(
    manifest?.fonts,
    window.__AFFINE_FONT_ASSETS__
  );

  const start = async wasm => {
    installPlaygroundPreviewBridge(wasm, location.origin + '/');
    const entry = wasm.mount_web_desktop_host
      ? 'mount_web_desktop_host'
      : 'wasm_desktop_main';
    const store = await startDesktop(
      { ...wasm, [entry]: waitForGraphics(wasm[entry]) },
      fontAssets,
      location.search,
      matchMedia('(prefers-color-scheme: dark)').matches,
      window.__playgroundPreview
    );
    flushDesktopOnHide(wasm, store, window);
  };

  if (await supportsWebGpu()) {
    const existing = new Set(document.querySelectorAll('canvas'));
    try {
      await start(await import('/pkg/affine_desktop.js'));
      return;
    } catch (error) {
      console.warn('WebGPU failed. Start with WebGL2.', error);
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

  await start(await import('/pkg/affine_desktop_webgl.js'));
}

if (prepareWebAuth(window, '/desktop/')) {
  await bootDesktop().catch(error => {
    console.error(error);
    const notice = document.createElement('p');
    notice.setAttribute('role', 'alert');
    notice.textContent = `AFFiNE Desktop could not start: ${error.message}`;
    document.body.append(notice);
  });
}

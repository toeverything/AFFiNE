import { installPlaygroundPreviewBridge } from '../preview-workers.js';
import { prepareWebAuth } from '../src/auth-host.js';
import { desktopFontUrls, flushDesktopOnHide, startDesktop } from './start.js';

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

  const fontAssets = desktopFontUrls(
    manifest?.fonts,
    window.__AFFINE_FONT_ASSETS__
  );

  const wasm = await import('/pkg/affine_desktop.js');
  installPlaygroundPreviewBridge(wasm, location.origin + '/');
  const store = await startDesktop(
    wasm,
    fontAssets,
    location.search,
    matchMedia('(prefers-color-scheme: dark)').matches,
    window.__playgroundPreview
  );
  flushDesktopOnHide(wasm, store, window);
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

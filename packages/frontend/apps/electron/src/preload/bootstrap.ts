import '@sentry/electron/preload';

import { pluginPreload } from '@affine/plugin-host/preload';
import { contextBridge } from 'electron';

import { isInternalUrl } from '../shared/internal-origin';
import { apis, appInfo, events } from './electron-api';
import { sharedStorage } from './shared-storage';
import { listenWorkerApis } from './worker';

const locationLike = (globalThis as { location?: { href?: unknown } }).location;

const currentUrl =
  typeof locationLike?.href === 'string' ? locationLike.href : null;

if (currentUrl && isInternalUrl(currentUrl)) {
  const { plugins, ...publicApis } = apis;
  if (
    BUILD_CONFIG.enablePlugins &&
    plugins &&
    process.isMainFrame &&
    appInfo.windowName === 'main' &&
    appInfo.viewId.startsWith('app-')
  ) {
    contextBridge.exposeInMainWorld('__takePluginHost', pluginPreload(plugins));
  }
  contextBridge.exposeInMainWorld('__appInfo', appInfo);
  contextBridge.exposeInMainWorld('__apis', publicApis);
  contextBridge.exposeInMainWorld('__events', events);
  contextBridge.exposeInMainWorld('__sharedStorage', sharedStorage);

  listenWorkerApis();
}

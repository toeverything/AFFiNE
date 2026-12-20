import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import {
  mkdir,
  readdir,
  readFile,
  realpath,
  rm,
  writeFile,
} from 'node:fs/promises';
import { extname, join, sep } from 'node:path';

import { I18n } from '@affine/i18n';
import { app, dialog, type IpcMainInvokeEvent, protocol } from 'electron';

import type { Grant, Installed } from '../types/desktop';
import { inspectFolder, installFolder } from './install';
import { identifier, path } from './manifest';
import { createUtility } from './utility';

const root = () => join(app.getPath('userData'), 'plugins');
const installDir = (id: string) => join(root(), identifier.parse(id));
const bundled = new Set<string>();
const library = () => join(process.resourcesPath, 'bundled-plugins');
const sourceDir = (id: string) =>
  bundled.has(id) ? join(library(), identifier.parse(id)) : installDir(id);
const dataDir = (id: string) =>
  join(app.getPath('userData'), 'plugins-data', identifier.parse(id));
const disabled = (id: string) => join(dataDir(id), 'disabled');
const resources = () =>
  app.isPackaged ? process.resourcesPath : join(app.getAppPath(), 'dist');
const enabled = async (id: string) =>
  readFile(disabled(id)).then(
    () => false,
    (error: NodeJS.ErrnoException) => error.code === 'ENOENT'
  );
const mime: Record<string, string> = {
  '.js': 'text/javascript',
  '.mjs': 'text/javascript',
  '.json': 'application/json',
  '.css': 'text/css',
  '.wasm': 'application/wasm',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
};

export function registerPluginProtocol() {
  if (!safe()) {
    const file =
      process.platform === 'win32' ? 'plugin-shift.exe' : 'plugin-shift';
    const state = spawnSync(join(resources(), file), [], {
      windowsHide: true,
      encoding: 'utf8',
      timeout: 500,
      killSignal: 'SIGKILL',
    });
    shiftAtLaunch = state.status === 0 && state.stdout?.trim() === 'shift';
  }
  protocol.handle('affine-plugin', async request => {
    try {
      const url = new URL(request.url);
      const id = identifier.parse(url.hostname);
      if (
        request.method !== 'GET' ||
        url.port ||
        url.username ||
        url.password
      ) {
        return new Response(null, { status: 403 });
      }
      const from = request.headers.get('Origin') || request.referrer;
      if (from) {
        const origin = new URL(from);
        if (
          origin.protocol === 'affine-plugin:'
            ? origin.hostname !== id
            : !(
                origin.protocol === 'assets:' ||
                (!app.isPackaged && origin.hostname === 'localhost')
              )
        ) {
          return new Response(null, { status: 403 });
        }
      }
      const folder = sourceDir(id);
      const file = await realpath(
        join(folder, path.parse(decodeURIComponent(url.pathname.slice(1))))
      );
      if (!file.startsWith(folder + sep)) {
        throw new Error('Invalid asset');
      }
      return new Response(new Uint8Array(await readFile(file)), {
        headers: {
          'Content-Type': mime[extname(file)] ?? 'application/octet-stream',
          'Access-Control-Allow-Origin':
            request.headers.get('Origin') ?? 'assets://.',
          'X-Content-Type-Options': 'nosniff',
        },
      });
    } catch {
      return new Response(null, { status: 404 });
    }
  });
}

// An installation object represents one generation, even for a reinstall of
// the same version. Old pages must rediscover it before using the new files.
type Installation = {
  id: string;
  changing: boolean;
  worker?: ReturnType<typeof spawn>;
};
const installations = new Map<string, Installation>();

function installation(id: string): Installation {
  let current = installations.get(id);
  if (!current) {
    current = { id, changing: false };
    installations.set(id, current);
  }
  return current;
}

type Session = {
  frame: Electron.WebFrameMain;
  grants: Map<string, { target: Installation; node: boolean }>;
  disconnect: Set<() => void>;
};
const sessions = new WeakMap<Electron.WebContents, Session>();

function openSession({ sender, senderFrame }: IpcMainInvokeEvent) {
  if (
    !senderFrame ||
    senderFrame.detached ||
    senderFrame !== sender.mainFrame ||
    sessions.has(sender)
  ) {
    throw new Error('Invalid plugin session');
  }
  const session: Session = {
    frame: senderFrame,
    grants: new Map(),
    disconnect: new Set(),
  };
  sessions.set(sender, session);
  const close = () => {
    sessions.delete(sender);
    sender.off('destroyed', close);
    sender.off('render-process-gone', close);
    sender.off('did-start-navigation', navigation);
    for (const disconnect of session.disconnect) {
      disconnect();
    }
  };
  const navigation = (details: {
    isMainFrame: boolean;
    isSameDocument: boolean;
  }) => {
    if (details.isMainFrame && !details.isSameDocument) {
      close();
    }
  };
  sender.once('destroyed', close);
  sender.once('render-process-gone', close);
  sender.on('did-start-navigation', navigation);
  return session;
}

function requireSession(e: IpcMainInvokeEvent) {
  const session = sessions.get(e.sender);
  if (
    safe() ||
    !session ||
    e.sender.isDestroyed() ||
    session.frame.detached ||
    session.frame !== e.senderFrame
  ) {
    throw new Error('Plugin client closed or missing grant');
  }
  return session;
}

function authorize(
  e: IpcMainInvokeEvent,
  grant: Grant,
  permission: 'node' | 'manage'
) {
  const session = requireSession(e);
  const access = session.grants.get(grant?.key);
  if (
    !access ||
    (permission === 'node' && !access.node) ||
    installations.get(access.target.id) !== access.target
  ) {
    throw new Error('Invalid plugin grant');
  }
  if (access.target.changing) {
    throw new Error('Plugin installation is changing');
  }
  return { session, target: access.target };
}

async function spawn(target: Installation, remove: () => void) {
  const { id } = target;
  if (!(await enabled(id))) {
    throw new Error('Plugin disabled');
  }
  const manifest = await inspectFolder(sourceDir(id));
  if (
    manifest.id !== id ||
    !manifest.node ||
    !manifest.capabilities.includes('node') ||
    !manifest.platforms.includes('desktop')
  ) {
    throw new Error('Node access denied');
  }
  const cwd = dataDir(id);
  await mkdir(cwd, { recursive: true });
  if (target.changing) {
    throw new Error('Plugin installation is changing');
  }
  return createUtility(
    id,
    cwd,
    join(resources(), 'plugin-runner.js'),
    join(sourceDir(id), manifest.node),
    remove
  );
}

function workerFor(target: Installation) {
  if (target.worker) {
    return target.worker;
  }
  const remove = () => {
    if (target.worker === proc) {
      target.worker = undefined;
    }
  };
  const proc = spawn(target, remove);
  target.worker = proc;
  proc.catch(remove);
  return proc;
}

async function changeInstallation(
  target: Installation,
  operation: 'replace' | 'remove' | 'toggle',
  change: () => Promise<void>
) {
  if (target.changing) {
    throw new Error('Plugin installation is changing');
  }
  target.changing = true;
  try {
    // Keep retiring workers registered until exit, including those already
    // stopping after a navigation. A timeout must leave the files untouched.
    const worker = await target.worker?.catch(() => undefined);
    await worker?.shutdown();
    try {
      await change();
    } finally {
      if (operation !== 'toggle') {
        installations.delete(target.id);
      }
    }
  } finally {
    target.changing = false;
  }
}
let shiftAtLaunch = false;
const safe = () => shiftAtLaunch || process.argv.includes('--disable-plugins');
export const pluginHandlers = {
  safeMode: async () => safe(),
  choose: async (e: IpcMainInvokeEvent, folder: boolean) => {
    requireSession(e);
    const result = await dialog.showOpenDialog({
      title: folder
        ? I18n['com.affine.plugins.choose-folder']()
        : I18n['com.affine.plugins.choose-zip'](),
      properties: [folder ? 'openDirectory' : 'openFile'],
      filters: folder
        ? []
        : [{ name: I18n['com.affine.plugins.zip'](), extensions: ['zip'] }],
    });
    return result.canceled ? undefined : result.filePaths[0];
  },
  list: async (e: IpcMainInvokeEvent) => {
    if (safe()) {
      return [];
    }
    const session = openSession(e);
    await mkdir(root(), { recursive: true });
    const result: Installed[] = [];
    if (app.isPackaged) {
      const included = await readdir(library(), { withFileTypes: true }).catch(
        () => []
      );
      for (const entry of included) {
        if (entry.isDirectory() && identifier.safeParse(entry.name).success) {
          bundled.add(entry.name);
        }
      }
    }
    for (const id of new Set([...bundled, ...(await readdir(root()))])) {
      if (!identifier.safeParse(id).success) {
        continue;
      }
      const target = installation(id);
      if (target.changing) {
        continue;
      }
      try {
        const manifest = await inspectFolder(sourceDir(id));
        const active = await enabled(id);
        if (
          manifest.id === id &&
          !target.changing &&
          installations.get(id) === target
        ) {
          const grant = { key: randomUUID() };
          const node =
            !!manifest.node &&
            manifest.capabilities.includes('node') &&
            manifest.platforms.includes('desktop');
          session.grants.set(grant.key, { target, node });
          result.push({
            id,
            manifest,
            grant,
            node,
            enabled: active,
            bundled: bundled.has(id),
          });
        }
      } catch (err) {
        console.warn(`Invalid plugin ${id}`, err);
      }
    }
    return result;
  },
  install: async (e: IpcMainInvokeEvent, source: string, hash?: string) => {
    const session = requireSession(e);
    return installFolder(
      root(),
      source,
      hash,
      async manifest => {
        if (bundled.has(manifest.id)) {
          throw new Error(I18n['com.affine.plugins.included-update']());
        }
        const { response } = await dialog.showMessageBox({
          type: 'warning',
          message: I18n['com.affine.plugins.trust-install']({
            name: manifest.name,
            version: manifest.version,
            id: manifest.id,
          }),
          detail: [
            [manifest.tier, ...manifest.capabilities].join(' · '),
            I18n['com.affine.plugins.install-warning'](),
          ].join('\n'),
          buttons: [
            I18n.Cancel(),
            I18n['com.affine.plugins.install-confirm'](),
          ],
          cancelId: 0,
          defaultId: 0,
        });
        return response === 1 && requireSession(e) === session;
      },
      (id, replace) => changeInstallation(installation(id), 'replace', replace)
    );
  },
  enable: async (e: IpcMainInvokeEvent, grant: Grant, value: boolean) => {
    const { target } = authorize(e, grant, 'manage');
    const { id } = target;
    await changeInstallation(target, 'toggle', async () => {
      await mkdir(dataDir(id), { recursive: true });
      if (value) {
        await rm(disabled(id), { force: true });
      } else {
        await writeFile(disabled(id), '1');
      }
    });
  },
  remove: async (e: IpcMainInvokeEvent, grant: Grant) => {
    const { target } = authorize(e, grant, 'manage');
    const { id } = target;
    if (bundled.has(id)) {
      throw new Error(I18n['com.affine.plugins.included-remove']());
    }
    await changeInstallation(target, 'remove', async () => {
      await rm(installDir(id), { recursive: true, force: true });
      await rm(dataDir(id), { recursive: true, force: true });
    });
  },
  stop: async (e: IpcMainInvokeEvent, grant: Grant) => {
    const { target, session } = authorize(e, grant, 'node');
    (await target.worker)?.release(session);
  },
  events: async (e: IpcMainInvokeEvent, grant: Grant) => {
    const { target, session } = authorize(e, grant, 'node');
    const worker = await target.worker;
    authorize(e, grant, 'node');
    return worker?.events(session) ?? [];
  },
  call: async (
    e: IpcMainInvokeEvent,
    grant: Grant,
    method: string,
    args: unknown[],
    event = false
  ) => {
    const { target, session } = authorize(e, grant, 'node');
    const previous = target.worker;
    let proc = previous ?? workerFor(target);
    let worker = await proc;
    if (previous && worker.stopping) {
      // The last tab closed. Never overlap utility processes for this ID.
      await worker.shutdown();
      authorize(e, grant, 'node');
      proc = workerFor(target);
      worker = await proc;
    }
    try {
      authorize(e, grant, 'node');
      if (target.worker !== proc) {
        throw new Error('Utility process stopped');
      }
    } catch (error) {
      // Another window may be waiting on the same spawn promise.
      queueMicrotask(worker.stopIfIdle);
      throw error;
    }
    return worker.call(session, method, args, event);
  },
};

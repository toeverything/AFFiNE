import { apiVersion } from './api-version';
import { pluginAssets } from './assets';
import { dataAPI } from './data';
import { nodePorts } from './desktop-bridge';
import type { Host } from './host';
import { copy } from './json';
import type { Entry, Handler, Mount, Options } from './plugin';
import type { PluginPreferences } from './preferences';
import { ui } from './ui';
import type { WorkspaceInfo } from './workspace';

function nodeAPI(
  options: Options,
  entry: Entry,
  check: (capability: string) => void
) {
  const node = nodePorts.get(entry.source);
  const { manifest, lifetime } = entry;
  if (!node || !manifest.node || options.platform !== 'desktop') {
    return undefined;
  }
  return {
    call: (method: string, ...args: unknown[]) => {
      check('node');
      return node.call(method, copy(args));
    },
    emit: (name: string, ...args: unknown[]) => {
      check('node');
      return node.emit(name, copy(args));
    },
    onEvent: (name: string, fn: Handler) => {
      check('node');
      return lifetime.add(node.onEvent(name, fn));
    },
  };
}

export function createContext(
  host: Host,
  entry: Entry,
  options: Options,
  preferences: PluginPreferences
) {
  const { manifest, lifetime } = entry;
  const { id } = manifest;
  const check = (capability?: string) => {
    lifetime.assertActive();
    if (
      capability &&
      !manifest.capabilities.some(value => value === capability)
    ) {
      throw new Error(`Missing capability: ${capability}`);
    }
  };
  const data = dataAPI(
    host.binding,
    id,
    lifetime,
    check,
    manifest.capabilities.includes('workspace.write')
  );
  const actions = host.actions.context(manifest, host.binding, lifetime, check);

  return {
    plugin: { id, version: manifest.version },
    env: Object.freeze({
      platform: options.platform,
      affineVersion: options.version,
      apiVersion,
    }),
    signal: lifetime.signal,
    selection: actions.selection,
    ...pluginAssets(entry, check),
    subscriptions: lifetime.subscriptions,
    onDispose: lifetime.add,
    log: console,
    ...data,
    storage: {
      ...data.storage,
      device: preferences.deviceStorage(id, lifetime, check),
    },
    commands: {
      ...actions.commands,
      register: (key: string, fn: Handler) => {
        check();
        return host.registerHandler(entry, key, fn);
      },
      execute: (key: string, ...args: unknown[]) => {
        check();
        return host.execute(key, ...args);
      },
    },
    settings: preferences.context(entry),
    net: {
      fetch: (url: string, init?: RequestInit) => {
        check('net');
        const signal = init?.signal
          ? AbortSignal.any([lifetime.signal, init.signal])
          : lifetime.signal;
        return fetch(url, { ...init, signal });
      },
    },
    search: {
      query: async (
        ws: WorkspaceInfo,
        text: string,
        queryOptions?: unknown
      ) => {
        check();
        const workspace = host.binding.require(ws);
        if (!options.search) {
          throw new Error('Search unavailable');
        }
        const results = await options.search(ws, text, queryOptions);
        check();
        if (host.binding.workspace !== workspace) {
          throw new Error('Closed workspace');
        }
        return results;
      },
      registerContentProvider: (fn: Handler) => {
        check();
        const provider = { owner: entry, fn };
        host.providers.add(provider);
        const subscription = lifetime.add(() => {
          host.providers.delete(provider);
          host.providerUpdates.emit();
        });
        host.providerUpdates.emit();
        return subscription;
      },
    },
    ui: {
      ...ui(lifetime, host.actions.anchor),
      registerBlockMarkers: actions.registerBlockMarkers,
      slots: {
        register: (key: string, fn: Mount) => {
          check();
          const declaration = manifest.contributes.slots.find(
            slot => slot.id === key || slot.slot === key
          );
          if (!declaration || host.slots.has(declaration.id)) {
            throw new Error(`Undeclared or duplicate slot ${key}`);
          }
          host.slots.set(declaration.id, { owner: entry, fn });
          host.update();
          return lifetime.add(() => {
            host.slots.delete(declaration.id);
            host.update();
          });
        },
      },
    },
    node: nodeAPI(options, entry, check),
    plugins: {
      exports: (dependency: string) => {
        check();
        if (!Object.hasOwn(manifest.dependencies, dependency)) {
          throw new Error(`Undeclared dependency ${dependency}`);
        }
        return host.entries.get(dependency)?.exports;
      },
    },
    ...(manifest.tier === 'internals' ? host.extensions.internals(entry) : {}),
  };
}

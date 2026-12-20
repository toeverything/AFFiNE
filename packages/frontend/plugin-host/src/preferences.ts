import type { YMapEvent } from 'yjs';

import { copy, type Json } from './json';
import { type Lifetime, Signal } from './lifetime';
import type { Entry, Options } from './plugin';
import type { WorkspaceBinding } from './workspace';

type Settings = Record<string, Json>;

function isSettings(value: unknown): value is Settings {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

export class PluginPreferences {
  private readonly changed = new Signal<{
    id: string;
    key: string;
    workspace: boolean;
  }>();

  constructor(
    private readonly storage: Options['storage'],
    private readonly binding: WorkspaceBinding,
    private readonly update: () => void
  ) {}

  private emitChanges(
    id: string,
    previous: Settings,
    next: Settings,
    workspace: boolean
  ) {
    const keys = new Set([...Object.keys(previous), ...Object.keys(next)]);
    for (const key of keys) {
      if (JSON.stringify(previous[key]) !== JSON.stringify(next[key])) {
        this.changed.emit({ id, key, workspace });
      }
    }
  }

  observeWorkspace() {
    const settings = this.binding
      .require()
      .rootYDoc.getMap<Settings>('plugin-settings');
    const observe = (event: YMapEvent<Settings>) => {
      for (const id of event.keysChanged) {
        const previous = event.changes.keys.get(id)?.oldValue ?? {};
        this.emitChanges(id, previous, settings.get(id) ?? {}, true);
      }
      this.update();
    };
    settings.observe(observe);
    const unsubscribe = this.binding.closed.subscribe(() => {
      unsubscribe();
      settings.unobserve(observe);
    });
  }

  private key(id: string) {
    return 'plugin:' + id + ':';
  }

  clearDeviceData(id: string) {
    this.storage.removeItem(this.key(id) + 'device');
    this.storage.removeItem(this.key(id) + 'failures');
  }

  failures(id: string) {
    return Number(this.storage.getItem(this.key(id) + 'failures')) || 0;
  }

  record(entry: Entry, count: number) {
    try {
      this.storage.setItem(
        this.key(entry.manifest.id) + 'failures',
        String(count)
      );
    } catch (err) {
      console.warn(err);
    }
  }

  private device(id: string) {
    const storageKey = this.key(id) + 'device';
    const read = (): Settings => {
      const raw = this.storage.getItem(storageKey);
      if (raw !== null) {
        try {
          const record = JSON.parse(raw);
          if (isSettings(record)) {
            return record;
          }
        } catch {
          // A subsequent save can replace the malformed record.
        }
      }
      return {};
    };
    function get(key: string) {
      const values = read();
      return Object.hasOwn(values, key) ? values[key] : undefined;
    }
    return {
      get,
      set: (key: string, value: Json) => {
        this.storage.setItem(
          storageKey,
          JSON.stringify({ ...read(), [key]: copy(value) })
        );
      },
      delete: (key: string) => {
        const values = read();
        delete values[key];
        this.storage.setItem(storageKey, JSON.stringify(values));
      },
      entries: read,
    };
  }

  settings(entry: Entry, workspace: boolean) {
    const id = entry.manifest.id;
    const stored = workspace
      ? this.binding
          .require()
          .rootYDoc.getMap<Settings>('plugin-settings')
          .get(id)
      : this.device(id).get('settings');
    const settings = isSettings(stored) ? copy(stored) : {};
    entry.validate?.(settings);
    return settings;
  }

  save(entry: Entry, values: Settings, workspace: boolean) {
    const id = entry.manifest.id;
    const data = copy(values);
    if (entry.validate && !entry.validate(data)) {
      throw new Error(JSON.stringify(entry.validate.errors));
    }
    if (workspace) {
      if (!entry.manifest.capabilities.includes('workspace.write')) {
        throw new Error('Requires workspace.write');
      }
      // The Yjs observer publishes changes for local and remote writes.
      this.binding
        .writable()
        .rootYDoc.getMap<Settings>('plugin-settings')
        .set(id, data);
      return;
    }

    const previous = this.settings(entry, false);
    this.device(id).set('settings', data);
    this.emitChanges(id, previous, data, false);
    this.update();
  }

  context(entry: Entry) {
    const { lifetime, manifest, source } = entry;
    const read = (key: string, workspace: boolean) => {
      const values = this.settings(entry, workspace);
      return Object.hasOwn(values, key) ? values[key] : undefined;
    };

    return {
      set: (key: string, value: Json, scope = 'user') => {
        lifetime.assertActive();
        if (
          !source.schema?.properties ||
          !Object.hasOwn(source.schema.properties, key)
        ) {
          throw new Error(`Undeclared setting ${key}`);
        }
        const workspace = scope === 'workspace';
        this.save(
          entry,
          { ...this.settings(entry, workspace), [key]: value },
          workspace
        );
      },
      get: (key: string, scope = 'user') => {
        lifetime.assertActive();
        return read(key, scope === 'workspace');
      },
      onDidChange: (
        key: string,
        callback: (value: Json | undefined) => void,
        scope = 'user'
      ) => {
        lifetime.assertActive();
        const workspace = scope === 'workspace';
        return lifetime.add(
          this.changed.subscribe(event => {
            if (
              event.id === manifest.id &&
              event.key === key &&
              event.workspace === workspace
            ) {
              return callback(read(key, workspace));
            }
          })
        );
      },
    };
  }

  deviceStorage(
    id: string,
    lifetime: Lifetime,
    check: (capability: string) => void
  ) {
    const device = this.device(id);
    const deviceChanges = new Signal<string[]>();
    return {
      entries: () => {
        check('storage');
        return Object.fromEntries(
          Object.entries(device.entries())
            .filter(([k]) => k.startsWith('data:'))
            .map(([k, v]) => [k.slice(5), v])
        );
      },
      onDidChange: (fn: (keys: string[]) => void) => {
        check('storage');
        return lifetime.add(deviceChanges.subscribe(keys => fn([...keys])));
      },
      get: (key: string) => {
        check('storage');
        return device.get('data:' + key);
      },
      set: (key: string, value: Json) => {
        check('storage');
        device.set('data:' + key, value);
        deviceChanges.emit([key]);
      },
      delete: (key: string) => {
        check('storage');
        device.delete('data:' + key);
        deviceChanges.emit([key]);
      },
    };
  }
}

import { I18n } from '@affine/i18n';
import Ajv from 'ajv';

import { Actions } from './actions';
import { resolveAPI } from './api-version';
import { createContext } from './context';
import { nodePorts } from './desktop-bridge';
import { ExtensionRegistry } from './extension-registry';
import type { Json } from './json';
import { bounded, Lifetime, Signal } from './lifetime';
import {
  type Manifest,
  manifest as manifestSchema,
  resolvePlugins,
} from './manifest';
import {
  type Entry,
  type Handler,
  type Hook,
  isEnabled,
  matchesActivation,
  type Options,
  type SlotRegistration,
  type Source,
} from './plugin';
import { PluginPreferences } from './preferences';
import { notify, ui } from './ui';
import { WorkspaceBinding } from './workspace';

export class Host {
  readonly actions = new Actions();
  readonly entries = new Map<string, Entry>();
  readonly errors: string[] = [];
  readonly binding = new WorkspaceBinding();
  readonly updates = new Signal<void>();
  readonly editorUpdates = new Signal<void>();
  readonly replayBlocks = new Signal<void>();
  revision = 0;
  editorRevision = 0;
  mountedEditors = 0;
  needsReload = false;
  readonly providers = new Set<Hook<Handler>>();
  readonly providerUpdates = new Signal<void>();
  readonly slots = new Map<string, SlotRegistration>();
  readonly extensions: ExtensionRegistry;
  account?: string;

  private readonly commands = new Map<string, Entry>();
  private readonly handlers = new Map<string, Handler>();
  private readonly preferences: PluginPreferences;
  private transitions = Promise.resolve();
  private running = false;
  private readonly deferredEvents = new Set<string>();

  constructor(private readonly options: Options) {
    this.extensions = new ExtensionRegistry(
      options,
      (entry, reason) => this.fail(entry, reason),
      this.refresh
    );
    this.preferences = new PluginPreferences(
      options.storage,
      this.binding,
      this.update
    );
    this.binding.opened.subscribe(() => {
      this.preferences.observeWorkspace();
      this.fire('onWorkspace').catch(console.error);
    });
    this.binding.activeChanged.subscribe(this.update);
    this.binding.selected.subscribe(() => {
      this.fire('onDoc').catch(console.error);
    });
  }

  get mobile() {
    return (
      this.options.platform === 'ios' || this.options.platform === 'android'
    );
  }

  update = () => {
    this.revision++;
    this.updates.emit();
  };

  refresh = (failed = false) => {
    if (this.mountedEditors && !failed) {
      if (!this.needsReload) {
        notify(I18n['com.affine.plugins.reload-notice']());
      }
      this.needsReload = true;
      this.update();
      return;
    }
    this.editorRevision++;
    queueMicrotask(() => this.editorUpdates.emit());
  };

  private dispose(entry: Entry) {
    entry.generation++;
    entry.lifetime.dispose();
    entry.exports = undefined;
    entry.pending = undefined;
    void nodePorts.get(entry.source)?.stop().catch(console.error);
  }

  fail(entry: Entry, reason: unknown) {
    if (entry.status === 'failed' || entry.lifetime.disposed) {
      return;
    }
    entry.status = 'failed';
    entry.reason = String(reason);
    this.preferences.record(entry, entry.failures + 1);
    for (const dependency of this.entries.values()) {
      if (
        dependency.manifest.dependencies[entry.manifest.id] &&
        !dependency.lifetime.disposed &&
        dependency.status !== 'disabled'
      ) {
        this.fail(dependency, `Dependency failed: ${entry.manifest.id}`);
      }
    }
    this.dispose(entry);
    notify(`${entry.manifest.name}: ${entry.reason}`);
    this.update();
  }

  async load(sources: Source[]) {
    const candidates = new Map<string, Manifest>();
    for (const source of sources) {
      try {
        const manifest = manifestSchema.parse(source.manifest);
        if (this.entries.has(manifest.id)) {
          throw new Error(`Duplicate plugin ${manifest.id}`);
        }
        const failures = this.preferences.failures(manifest.id);
        const entry: Entry = {
          manifest,
          source,
          lifetime: new Lifetime(),
          status: 'discovered',
          failures,
          generation: 0,
        };
        this.entries.set(manifest.id, entry);
        if (source.enabled === false || failures >= 3) {
          entry.status = 'disabled';
          if (failures >= 3) {
            entry.reason = I18n['com.affine.plugins.failed-starts']();
          }
        } else {
          candidates.set(manifest.id, manifest);
        }
      } catch (err) {
        this.errors.push(String(err));
      }
    }
    const { order, failures } = resolvePlugins(
      candidates,
      this.options.platform,
      this.options.version
    );
    for (const [id, reason] of failures) {
      const entry = this.requireEntry(id);
      entry.status = 'disabled';
      entry.reason = reason;
    }
    for (const id of order) {
      const entry = this.requireEntry(id);
      if (!entry.lifetime.disposed) {
        await this.configure(entry, 'startup');
      }
    }
    this.update();
  }

  private requireEntry(id: string) {
    const entry = this.entries.get(id);
    if (!entry) {
      throw new Error(`Unknown plugin ${id}`);
    }
    return entry;
  }

  private async configure(entry: Entry, phase: 'startup' | 'enable') {
    const { manifest, lifetime, source } = entry;
    try {
      for (const id of Object.keys(manifest.dependencies)) {
        const dependency = this.entries.get(id);
        if (!dependency || !isEnabled(dependency.status)) {
          throw new Error(`Unavailable dependency: ${id}`);
        }
      }
      if (manifest.contributes.settings) {
        if (!source.schema) {
          throw new Error('Missing settings schema');
        }
        if (source.schema.type !== 'object') {
          throw new Error('Settings schema must describe an object');
        }
        entry.validate = new Ajv({
          strict: false,
          allErrors: true,
          useDefaults: true,
        }).compile(source.schema);
      }
      const plugin = await bounded(source.load, this.options.timeout);
      if (lifetime.disposed || entry.lifetime !== lifetime) {
        return;
      }
      entry.plugin = plugin;
      entry.status = 'loaded';
      if (plugin.configure && manifest.tier !== 'internals') {
        throw new Error('configure requires internals tier');
      }
      if (manifest.contributes.blockFlavours.length && !plugin.configure) {
        throw new Error('Block schemas require configure');
      }
      // The framework is built after load(), even when session checks delay
      // start(). Enabling a plugin cannot reopen the registration window.
      if (plugin.configure && (phase === 'enable' || this.running)) {
        entry.status = 'pending reload';
        this.update();
        return;
      }
      if (plugin.configure) {
        await bounded(
          () => this.extensions.configure(entry),
          this.options.timeout
        );
      }

      this.registerCommands(entry);
      if (source.css !== undefined) {
        ui(lifetime).injectStyle(source.css);
      }
      entry.status = 'configured';
    } catch (error) {
      if (entry.lifetime === lifetime) {
        this.fail(entry, error);
      }
    }
  }

  private registerCommands(entry: Entry) {
    const { manifest, lifetime } = entry;
    for (const command of manifest.contributes.commands) {
      if (this.commands.has(command.id)) {
        throw new Error(`Duplicate command ${command.id}`);
      }
      this.commands.set(command.id, entry);
      this.actions.register(command, lifetime);
      lifetime.add(() => this.commands.delete(command.id));
      const off = this.options.palette?.(command, async () => {
        try {
          await this.execute(command.id);
        } catch (error) {
          notify(`${manifest.name}: ${String(error)}`);
        }
      });
      if (off) {
        lifetime.add(off);
      }
    }
  }

  async start() {
    this.running = true;
    for (const event of this.deferredEvents) {
      await this.fire(event);
    }
    this.deferredEvents.clear();
    await this.fire('onStartup');
    if (this.binding.current) {
      await this.fire('onWorkspace');
    }
    if (this.binding.activeDocId) {
      await this.fire('onDoc');
    }
  }

  async fire(event: string) {
    if (!this.running) {
      if (event.startsWith('onBlock:') || event.startsWith('onSlot:')) {
        this.deferredEvents.add(event);
      }
      return;
    }
    await Promise.allSettled(
      [...this.entries.values()]
        .filter(
          entry =>
            entry.status === 'configured' &&
            matchesActivation(entry.manifest, event)
        )
        .map(entry => this.activate(entry.manifest.id))
    );
  }

  async activate(id: string): Promise<unknown> {
    // Commands are registered during load, before startup has verified the
    // session. Reject early calls without marking the plugin as failed.
    if (!this.running) {
      throw new Error('Plugin host has not started');
    }
    const entry = this.entries.get(id);
    if (!entry || !isEnabled(entry.status)) {
      throw new Error(`${id} unavailable`);
    }
    if (entry.pending) {
      return entry.pending;
    }
    const generation = entry.generation;
    entry.pending = Promise.resolve()
      .then(async () => {
        for (const dependency of Object.keys(entry.manifest.dependencies)) {
          await this.activate(dependency);
        }
        if (generation !== entry.generation) {
          throw new Error('Activation canceled');
        }
        const api = resolveAPI(entry.manifest.apiVersion);
        if (!api) {
          throw new Error('Unsupported API version');
        }
        const result = await bounded(
          () => entry.plugin?.activate?.(api.adapt(this.context(entry))),
          this.options.timeout
        );
        if (generation !== entry.generation) {
          throw new Error('Activation canceled');
        }
        entry.exports = result;
        entry.status = 'active';
        entry.failures = 0;
        this.preferences.record(entry, 0);
        this.update();
        return result;
      })
      .catch(err => {
        if (generation === entry.generation) {
          this.fail(entry, err);
        }
        throw err;
      });
    return entry.pending;
  }

  context(entry: Entry) {
    entry.lifetime.assertActive();
    return createContext(this, entry, this.options, this.preferences);
  }

  registerHandler(entry: Entry, id: string, handler: Handler) {
    if (this.commands.get(id) !== entry || this.handlers.has(id)) {
      throw new Error(`Duplicate or undeclared command ${id}`);
    }
    this.handlers.set(id, handler);
    return entry.lifetime.add(() => this.handlers.delete(id));
  }

  execute = async (id: string, ...args: unknown[]) => {
    const owner = this.commands.get(id);
    if (!owner) {
      if (this.options.execute) {
        return this.options.execute(id);
      }
      throw new Error(`Unknown command: ${id}`);
    }
    // Direct plugin execution bypasses the app's command registry. Activation
    // is shared with the registry notification when invoked via the palette.
    void this.fire('onCommand:' + id).catch(console.error);
    await this.activate(owner.manifest.id);
    const handler = this.handlers.get(id);
    if (!handler) {
      throw new Error(`No handler for ${id}`);
    }
    return handler(...args);
  };

  enable(id: string, enabled: boolean) {
    // Saving a preference may require IPC. Keep concurrent toggles in order
    // so two enables cannot import twice or orphan an active lifetime.
    const next = this.transitions.then(() => this.toggle(id, enabled));
    // The caller receives the rejection. A failed operation must not block
    // every subsequent toggle in the queue.
    this.transitions = next.catch(() => undefined);
    return next;
  }

  private async toggle(id: string, enabled: boolean) {
    const entry = this.requireEntry(id);
    try {
      if (!enabled) {
        for (const dependent of this.dependents(id)) {
          await this.disable(dependent);
        }
        await this.disable(entry);
      } else if (entry.status === 'disabled' || entry.status === 'failed') {
        await this.enableEntry(entry);
      }
    } finally {
      // Dependents may already have changed state before a later save failed.
      this.update();
    }
  }

  // Use the same order for confirmation and teardown. Dependents may need
  // their dependencies' exports during cleanup.
  dependents(id: string) {
    const visited = new Set([id]);
    const result: Entry[] = [];
    const visit = (dependency: string) => {
      for (const entry of this.entries.values()) {
        const { manifest, status } = entry;
        if (
          isEnabled(status) &&
          manifest.dependencies[dependency] &&
          !visited.has(manifest.id)
        ) {
          visited.add(manifest.id);
          visit(manifest.id);
          result.push(entry);
        }
      }
    };
    visit(id);
    return result;
  }

  private async disable(entry: Entry) {
    const { id } = entry.manifest;
    await this.options.setEnabled?.(id, false);
    this.dispose(entry);
    entry.status = entry.plugin?.configure ? 'pending reload' : 'disabled';
  }

  private async enableEntry(entry: Entry) {
    const { id } = entry.manifest;
    const candidates = new Map<string, Manifest>();
    for (const [key, candidate] of this.entries) {
      if (key === id || isEnabled(candidate.status)) {
        candidates.set(key, candidate.manifest);
      }
    }
    const { platform, version } = this.options;
    const reason = resolvePlugins(candidates, platform, version).failures.get(
      id
    );
    if (reason) {
      throw new Error(reason);
    }

    await this.options.setEnabled?.(id, true);
    this.preferences.record(entry, 0);
    entry.failures = 0;
    entry.reason = undefined;
    entry.lifetime = new Lifetime();
    entry.status = 'discovered';
    await this.configure(entry, 'enable');
    if (this.running) {
      await this.start();
      if (entry.manifest.activation.some(key => key.startsWith('onBlock:'))) {
        this.replayBlocks.emit();
      }
    }
  }

  settings(id: string, workspace = false) {
    return this.preferences.settings(this.requireEntry(id), workspace);
  }

  save(id: string, values: Record<string, Json>, workspace = false) {
    this.preferences.save(this.requireEntry(id), values, workspace);
  }

  clearDeviceData(id: string) {
    this.requireEntry(id);
    this.preferences.clearDeviceData(id);
  }
}

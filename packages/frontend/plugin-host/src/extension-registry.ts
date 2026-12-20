import type {
  BlockSchema,
  BlockSchemaExtension,
  BlockSchemaIdentifier,
  BlockSchemaType,
  ExtensionType,
  internalPrimitives,
  Text,
} from '@blocksuite/affine/store';
import type { Framework, GeneralIdentifier } from '@toeverything/infra';

import { assertSynchronous, Signal } from './lifetime';
import type { Entry, Handler, Hook, Options } from './plugin';
type Build = (scope: string) => unknown;

// The framework and editor build their registries at different times. Both
// commit a plugin's changes only after every hook from that plugin succeeds.
export class ExtensionRegistry {
  private configuring?: Entry;
  readonly created = new Signal<unknown>();
  readonly views = new Set<Hook<Build>>();
  readonly stores = new Set<Hook<Build>>();
  readonly schemas = new Map<string, BlockSchemaType>();
  private readonly schemaExtensions = new WeakSet<ExtensionType>();
  readonly framework = new Set<Hook<(framework: unknown) => unknown>>();

  constructor(
    private readonly options: Options,
    private readonly fail: (entry: Entry, reason: unknown) => void,
    private readonly refresh: (failed?: boolean) => void
  ) {}

  configure(entry: Entry) {
    this.configuring = entry;
    try {
      const result = entry.plugin?.configure?.(this.internals(entry, true));
      assertSynchronous(result, 'configure');
    } finally {
      this.configuring = undefined;
    }

    for (const flavour of entry.manifest.contributes.blockFlavours) {
      if (!this.schemas.has(flavour)) {
        throw new Error(`Missing schema for ${flavour}`);
      }
    }
  }

  applyFramework(framework: Framework) {
    // Framework.clone copies registration maps, preserving service identities.
    // Commit a second clone so a late callback cannot change the live graph.
    for (const owner of new Set([...this.framework].map(hook => hook.owner))) {
      if (owner.lifetime.disposed) {
        continue;
      }
      try {
        const draft = framework.clone();
        const start = performance.now();
        for (const hook of this.framework) {
          if (hook.owner !== owner) {
            continue;
          }
          const result = hook.fn(draft);

          assertSynchronous(result, 'Framework configuration');
          if (performance.now() - start >= (this.options.timeout ?? 10000)) {
            throw new Error('Framework configuration timed out');
          }
        }
        Object.assign(framework, draft.clone());
      } catch (error) {
        this.fail(owner, error);
      }
    }
  }

  applyExtensions(
    di: Parameters<ExtensionType['setup']>[0],
    kind: 'views' | 'stores',
    scope: string
  ) {
    const registry = this[kind];
    if (!registry.size) {
      return;
    }
    const { BlockSchemaIdentifier: schema } = this.options.modules[
      '@blocksuite/affine/store'
    ] as { BlockSchemaIdentifier: typeof BlockSchemaIdentifier };
    // A plugin can register several hooks. Publish all of its changes together,
    // only after the last setup succeeded. Keep the live container out of any
    // callbacks that retained a draft.
    const hooks = Array.from(registry);
    for (const owner of new Set(hooks.map(h => h.owner))) {
      if (owner.lifetime.disposed) {
        continue;
      }
      try {
        const draft = di.clone();
        for (const hook of hooks) {
          if (hook.owner !== owner || !registry.has(hook)) {
            continue;
          }
          const extensions = [hook.fn(scope)].flat(Infinity) as ExtensionType[];
          for (const ext of extensions) {
            if (!registry.has(hook)) {
              break;
            }
            if (!ext || typeof ext.setup !== 'function') {
              assertSynchronous(ext, 'BlockSuite extension');
              throw new Error('Expected a synchronous BlockSuite extension');
            }
            const before = draft.getFactoryAll(schema);
            const result: unknown = ext.setup(draft);

            assertSynchronous(result, 'BlockSuite setup');
            if (!this.schemaExtensions.has(ext)) {
              const after = draft.getFactoryAll(schema);
              if (
                before.size !== after.size ||
                [...before].some(([key, factory]) => after.get(key) !== factory)
              ) {
                throw new Error('Use editor.registerSchema during configure');
              }
            }
          }
        }
        if (!owner.lifetime.disposed) {
          Object.assign(di, draft.clone());
        }
      } catch (error) {
        this.fail(owner, error);
      }
    }
  }

  private register<T>(entry: Entry, set: Set<Hook<T>>, fn: T, editor = false) {
    const hook = { owner: entry, fn };
    set.add(hook);
    if (editor) {
      this.refresh();
    }
    return entry.lifetime.add(() => {
      set.delete(hook);
      if (editor) {
        this.refresh(entry.status === 'failed');
      }
    });
  }

  internals(entry: Entry, configuring = false) {
    const { lifetime } = entry;
    const configureOnly = () => {
      lifetime.assertActive();
      if (!configuring || this.configuring !== entry) {
        throw new Error('Only allowed during configure');
      }
    };
    return {
      modules: this.options.modules,
      framework: {
        configure: (fn: (framework: unknown) => void) => {
          configureOnly();
          return this.register(entry, this.framework, fn);
        },
        get: (identifier: GeneralIdentifier<unknown>) => {
          lifetime.assertActive();
          return this.options.service?.(identifier);
        },
      },
      editor: {
        registerSchema: (schema: BlockSchemaType) => {
          configureOnly();
          const flavour = schema.model.flavour;
          if (
            !entry.manifest.contributes.blockFlavours.includes(flavour) ||
            this.schemas.has(flavour)
          ) {
            throw new Error(
              `Undeclared or duplicate block flavour: ${flavour}`
            );
          }
          const store = this.options.modules['@blocksuite/affine/store'] as {
            BlockSchema: typeof BlockSchema;
            BlockSchemaExtension: typeof BlockSchemaExtension;
            internalPrimitives: typeof internalPrimitives;
            Text: typeof Text;
          };
          store.BlockSchema.parse(schema);
          const props = schema.model.props?.(store.internalPrimitives);
          if (
            !(props?.text instanceof store.Text) &&
            typeof props?.text !== 'string'
          ) {
            throw new Error(`Block ${flavour} requires a text fallback`);
          }
          const extension = store.BlockSchemaExtension(schema);
          this.schemaExtensions.add(extension);
          this.schemas.set(flavour, schema);
          const token = this.register(
            entry,
            this.stores,
            () => extension,
            true
          );
          return lifetime.add(() => {
            token.dispose();
            this.schemas.delete(flavour);
          });
        },
        registerView: (scopes: string[], build: Build) => {
          lifetime.assertActive();
          return this.register(
            entry,
            this.views,
            scope => (scopes.includes(scope) ? build(scope) : []),
            true
          );
        },
        registerStore: (build: Build) => {
          lifetime.assertActive();
          if (entry.manifest.contributes.blockFlavours.length) {
            configureOnly();
          }
          return this.register(entry, this.stores, build, true);
        },
        onDidCreate: (cb: Handler) => {
          lifetime.assertActive();
          return lifetime.add(this.created.subscribe(cb));
        },
      },
    };
  }
}

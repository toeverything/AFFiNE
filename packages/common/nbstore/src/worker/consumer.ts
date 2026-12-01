import { OpConsumer } from '@toeverything/infra/op';

import { type StorageConstructor } from '../impls';
import { RealtimeManager } from '../realtime';
import { TelemetryManager } from '../telemetry/manager';
import type { WorkerManagerOps, WorkerOps } from './ops';
import { StoreConsumer } from './store';

export type { WorkerManagerOps };

export interface StoreManagerConsumerOptions {
  mergeUpdates?: (updates: Uint8Array[]) => Promise<Uint8Array> | Uint8Array;
}

export class StoreManagerConsumer {
  private readonly storeDisposers = new Map<string, () => Promise<void>>();
  private readonly storePool = new Map<
    string,
    { store: StoreConsumer; refCount: number }
  >();
  private readonly pending = new Map<string, Promise<void>>();

  private serialize<T>(key: string, operation: () => Promise<T>): Promise<T> {
    const result = (this.pending.get(key) ?? Promise.resolve()).then(operation);
    const settled = result.then(
      () => {},
      () => {}
    );
    this.pending.set(key, settled);
    const clear = () => {
      if (this.pending.get(key) === settled) this.pending.delete(key);
    };
    settled.then(clear, clear);
    return result;
  }

  private readonly telemetry = new TelemetryManager();
  private readonly realtimeManagers = new Map<
    string,
    {
      manager: RealtimeManager;
      owners: Set<OpConsumer<WorkerManagerOps>>;
    }
  >();
  private readonly fallbackRealtime = new RealtimeManager();
  private defaultRealtimeEndpoint?: string;

  private normalizeRealtimeEndpoint(endpoint?: string) {
    if (!endpoint) {
      return undefined;
    }
    const trimmed = endpoint.trim();
    if (!trimmed) {
      return undefined;
    }
    return trimmed.replace(/\/+$/, '');
  }

  private getRealtimeEntry(endpoint?: string) {
    const key =
      this.normalizeRealtimeEndpoint(endpoint) ?? this.defaultRealtimeEndpoint;
    if (!key) {
      return undefined;
    }
    let entry = this.realtimeManagers.get(key);
    if (!entry) {
      entry = {
        manager: new RealtimeManager(),
        owners: new Set(),
      };
      this.realtimeManagers.set(key, entry);
    }
    return entry;
  }

  private getRealtimeManager(endpoint?: string) {
    return this.getRealtimeEntry(endpoint)?.manager ?? this.fallbackRealtime;
  }

  constructor(
    private readonly availableStorageImplementations: StorageConstructor[],
    private readonly options?: StoreManagerConsumerOptions
  ) {}

  bindConsumer(consumer: OpConsumer<WorkerManagerOps>) {
    this.registerHandlers(consumer);
  }

  private registerHandlers(consumer: OpConsumer<WorkerManagerOps>) {
    consumer.registerAll({
      open: ({ port, key, closeKey, options }) => {
        let dispose: (() => Promise<void>) | undefined;
        const opening = this.serialize(key, async () => {
          let entry = this.storePool.get(key);
          if (!entry) {
            entry = {
              store: new StoreConsumer(
                this.availableStorageImplementations,
                options,
                this.options
              ),
              refCount: 0,
            };
            this.storePool.set(key, entry);
          } else {
            await entry.store.reconfigure(options);
          }
          const storeRef = entry;
          const worker = new OpConsumer<WorkerOps>(port);
          storeRef.refCount++;
          storeRef.store.bindConsumer(worker);
          dispose = async () => {
            worker.destroy();
            port.close();
            storeRef.refCount--;
            if (storeRef.refCount === 0) {
              try {
                await storeRef.store.destroy();
              } finally {
                this.storePool.delete(key);
              }
            }
          };
          return closeKey;
        });
        this.storeDisposers.set(closeKey, () =>
          this.serialize(key, async () => {
            await dispose?.();
          })
        );
        return opening.catch(error => {
          this.storeDisposers.delete(closeKey);
          port.close();
          throw error;
        });
      },
      close: key => {
        const dispose = this.storeDisposers.get(key);
        if (!dispose) throw new Error('Worker not found');
        this.storeDisposers.delete(key);
        return dispose();
      },
      'telemetry.setContext': context => this.telemetry.setContext(context),
      'telemetry.track': event => this.telemetry.track(event),
      'telemetry.pageview': event => this.telemetry.pageview(event),
      'telemetry.flush': () => this.telemetry.flush(),
      'telemetry.getQueueState': () => this.telemetry.getQueueState(),
      'realtime.configure': context => {
        const key = this.normalizeRealtimeEndpoint(context.endpoint);
        if (!key) {
          return;
        }
        this.defaultRealtimeEndpoint = key;
        const entry = this.getRealtimeEntry(key);
        if (!entry) {
          return;
        }
        entry.owners.add(consumer);
        entry.manager.setContext({
          ...context,
          endpoint: key,
        });
      },
      'realtime.request': ({ endpoint, op, input, timeoutMs }) =>
        this.getRealtimeManager(endpoint).request(op, input, { timeoutMs }),
      'realtime.subscribe': ({ endpoint, topic, input }) =>
        this.getRealtimeManager(endpoint).subscribe(topic, input),
      'realtime.status': payload =>
        this.getRealtimeManager(payload?.endpoint).getStatus(),
      'realtime.dispose': ({ endpoint }) => {
        const key = this.normalizeRealtimeEndpoint(endpoint);
        if (!key) {
          return;
        }
        const entry = this.realtimeManagers.get(key);
        if (!entry) {
          return;
        }
        entry.owners.delete(consumer);
        if (entry.owners.size > 0) {
          return;
        }
        entry.manager.dispose();
        this.realtimeManagers.delete(key);
        if (this.defaultRealtimeEndpoint === key) {
          this.defaultRealtimeEndpoint = this.realtimeManagers
            .keys()
            .next().value;
        }
      },
    });
  }
}

import type { OpConsumer } from '@toeverything/infra/op';
import { isEqual } from 'lodash-es';
import { Observable } from 'rxjs';

import { type StorageConstructor } from '../impls';
import { CloudAwarenessStorage } from '../impls/cloud/awareness';
import { CloudBlobStorage } from '../impls/cloud/blob';
import { CloudDocStorage } from '../impls/cloud/doc';
import { SpaceStorage } from '../storage';
import type { AwarenessRecord } from '../storage/awareness';
import { Sync } from '../sync';
import type { PeerStorageOptions } from '../sync/types';
import { MANUALLY_STOP } from '../utils/throw-if-aborted';
import type { StoreInitOptions, WorkerOps } from './ops';

export interface StoreConsumerOptions {
  mergeUpdates?: (updates: Uint8Array[]) => Promise<Uint8Array> | Uint8Array;
}

export class StoreConsumer {
  private storages: PeerStorageOptions<SpaceStorage> | null = null;
  private sync: Sync | null = null;
  private initOptions: StoreInitOptions;
  private readonly docWrites = new Map<Promise<unknown>, string>();

  get ensureLocal() {
    if (!this.storages) {
      throw new Error('Not initialized');
    }
    return this.storages.local;
  }

  get ensureSync() {
    if (!this.sync) {
      throw new Error('Sync not initialized');
    }
    return this.sync;
  }

  get docStorage() {
    return this.ensureLocal.get('doc');
  }

  get docSync() {
    return this.ensureSync.doc;
  }

  get blobStorage() {
    return this.ensureLocal.get('blob');
  }

  get blobSync() {
    return this.ensureSync.blob;
  }

  get docSyncStorage() {
    return this.ensureLocal.get('docSync');
  }

  get awarenessStorage() {
    return this.ensureLocal.get('awareness');
  }

  get awarenessSync() {
    return this.ensureSync.awareness;
  }

  get indexerStorage() {
    return this.ensureLocal.get('indexer');
  }

  get indexerSync() {
    return this.ensureSync.indexer;
  }

  constructor(
    private readonly availableStorageImplementations: StorageConstructor[],
    init: StoreInitOptions,
    private readonly consumerOptions?: StoreConsumerOptions
  ) {
    this.initOptions = init;
    this.initWithOptions(init);
  }

  private createStorage(
    opt: StoreInitOptions['local'][keyof StoreInitOptions['local']]
  ) {
    if (opt === undefined) {
      return undefined;
    }
    const Storage = this.availableStorageImplementations.find(
      impl => impl.identifier === opt.name
    );
    if (!Storage) {
      throw new Error(`Storage implementation ${opt.name} not found`);
    }
    return new Storage(opt.opts);
  }

  private createRemote(options: StoreInitOptions['local']) {
    const remote = new SpaceStorage(
      Object.fromEntries(
        Object.entries(options).map(([type, opt]) => [
          type,
          this.createStorage(opt),
        ])
      )
    );
    const doc = remote.get('doc');
    if (doc instanceof CloudDocStorage) {
      const blob = remote.get('blob');
      const awareness = remote.get('awareness');
      if (blob instanceof CloudBlobStorage) blob.bindDocStorage(doc);
      if (awareness instanceof CloudAwarenessStorage)
        awareness.bindDocStorage(doc);
    }
    return remote;
  }

  private initWithOptions(init: StoreInitOptions) {
    this.storages = {
      local: new SpaceStorage(
        Object.fromEntries(
          Object.entries(init.local).map(([type, opt]) => {
            return [type, this.createStorage(opt)];
          })
        )
      ),
      remotes: Object.fromEntries(
        Object.entries(init.remotes).map(([peer, opts]) => {
          return [peer, this.createRemote(opts)];
        })
      ),
    };
    this.sync = new Sync(this.storages, {
      mergeUpdates: this.consumerOptions?.mergeUpdates,
    });
    this.storages.local.connect();
    for (const remote of Object.values(this.storages.remotes)) {
      remote.connect();
    }
    this.sync.start();
  }

  bindConsumer(consumer: OpConsumer<WorkerOps>) {
    this.registerHandlers(consumer);
  }

  async reconfigure(init: StoreInitOptions) {
    if (isEqual(this.initOptions, init)) return;
    if (!isEqual(this.initOptions.local, init.local)) {
      throw new Error(
        'Local storage configuration cannot change while a store is open'
      );
    }
    const storages = this.storages;
    if (!storages) throw new Error('Store is closed');
    const previous = storages.remotes;
    const remotes: Record<string, SpaceStorage> = {};
    const created: SpaceStorage[] = [];
    try {
      for (const [id, options] of Object.entries(init.remotes)) {
        if (isEqual(this.initOptions.remotes[id], options)) {
          remotes[id] = storages.remotes[id];
        } else {
          const remote = this.createRemote(options);
          created.push(remote);
          remotes[id] = remote;
          remote.connect();
        }
      }
      await this.ensureSync.reconfigure(remotes);
      this.initOptions = init;
    } catch (error) {
      for (const remote of created) {
        remote.disconnect();
        await remote.destroy();
      }
      throw error;
    }
    for (const [id, remote] of Object.entries(previous)) {
      if (remote !== remotes[id]) {
        remote.disconnect();
        await remote.destroy();
      }
    }
  }

  async destroy() {
    this.resumeSync();
    await this.sync?.stop();
    this.storages?.local.disconnect();
    await this.storages?.local.destroy();
    for (const remote of Object.values(this.storages?.remotes ?? {})) {
      remote.disconnect();
      await remote.destroy();
    }

    this.sync = null;
    this.storages = null;
  }

  private readonly ENABLE_BATTERY_SAVE_MODE_DELAY = 1000;
  private syncPauseTimeout: NodeJS.Timeout | null = null;
  private syncPaused = false;

  private pauseSync() {
    if (this.syncPauseTimeout || this.syncPaused) {
      return;
    }
    this.syncPauseTimeout = setTimeout(() => {
      if (!this.syncPaused) {
        this.indexerSync.pauseSync();
        this.syncPaused = true;
        console.log('[IndexerSync] paused');
      }
    }, this.ENABLE_BATTERY_SAVE_MODE_DELAY);
  }

  private resumeSync() {
    if (this.syncPauseTimeout) {
      clearTimeout(this.syncPauseTimeout);
      this.syncPauseTimeout = null;
    }
    if (this.syncPaused) {
      this.indexerSync.resumeSync();
      this.syncPaused = false;
      console.log('[IndexerSync] resumed');
    }
  }

  private enableBatterySaveMode() {
    console.log('[IndexerSync] enable battery save mode');
    this.indexerSync.enableBatterySaveMode();
  }

  private disableBatterySaveMode() {
    console.log('[IndexerSync] disable battery save mode');
    this.indexerSync.disableBatterySaveMode();
  }

  private registerHandlers(consumer: OpConsumer<WorkerOps>) {
    const collectJobs = new Map<
      string,
      (awareness: AwarenessRecord | null) => void
    >();
    let collectId = 0;
    consumer.registerAll({
      'docStorage.getDoc': (docId: string) => this.docStorage.getDoc(docId),
      'docStorage.getDocDiff': ({ docId, state }) =>
        this.docStorage.getDocDiff(docId, state),
      'docStorage.pushDocUpdate': async ({ update, origin }) => {
        if (this.docSync.isDeleted(update.docId)) {
          throw Object.assign(new Error('Document was deleted'), {
            name: 'DOC_DELETED',
          });
        }
        const write = this.docStorage.pushDocUpdate(update, origin);
        this.docWrites.set(write, update.docId);
        try {
          return await write;
        } finally {
          this.docWrites.delete(write);
        }
      },
      'docStorage.getDocTimestamps': after =>
        this.docStorage.getDocTimestamps(after ?? undefined),
      'docStorage.getDocTimestamp': docId =>
        this.docStorage.getDocTimestamp(docId),
      'docStorage.deleteDoc': (docId: string) =>
        this.docStorage.deleteDoc(docId),
      'docStorage.applyDocLifecycle': async ({ docId, lifecycle }) => {
        const remote = Object.values(this.storages?.remotes ?? {})
          .map(storage => storage.get('doc'))
          .find(storage => storage.applyDocLifecycle);
        const localOptions = this.initOptions.local.doc?.opts;
        const localWorkspace =
          localOptions &&
          'flavour' in localOptions &&
          localOptions.flavour === 'local';
        if (
          !remote?.applyDocLifecycle &&
          (lifecycle !== 'delete' || !localWorkspace)
        ) {
          throw new Error('Document lifecycle is unavailable');
        }
        const result = remote?.applyDocLifecycle
          ? await remote.applyDocLifecycle(docId, lifecycle)
          : { timestamp: new Date(), deletedDocIds: [docId] };
        if (result.deletedDocIds) {
          const drained = this.docSync.removeDocs(result.deletedDocIds);
          const ids = result.deletedDocIds;
          await Promise.all([
            drained,
            Promise.allSettled(
              Array.from(this.docWrites)
                .filter(([, id]) => ids.includes(id))
                .map(([write]) => write)
            ),
          ]);
          for (const id of result.deletedDocIds)
            await this.docStorage.deleteDoc(id);
        }
        await this.docSync.refreshWorkspaceState();
        return result;
      },
      'docStorage.subscribeDocDelete': () =>
        new Observable(subscriber =>
          this.docStorage.subscribeDocDelete?.(id => subscriber.next(id))
        ),
      'docStorage.subscribeDocUpdate': () =>
        new Observable(subscriber => {
          return this.docStorage.subscribeDocUpdate((update, origin) => {
            subscriber.next({ update, origin });
          });
        }),
      'docStorage.waitForConnected': (_, ctx) =>
        this.docStorage.connection.waitForConnected(ctx.signal),
      'blobStorage.getBlob': key => this.blobStorage.get(key),
      'blobStorage.setBlob': blob => this.blobStorage.set(blob),
      'blobStorage.deleteBlob': ({ key, permanently }) =>
        this.blobStorage.delete(key, permanently),
      'blobStorage.releaseBlobs': () => this.blobStorage.release(),
      'blobStorage.listBlobs': () => this.blobStorage.list(),
      'blobStorage.waitForConnected': (_, ctx) =>
        this.blobStorage.connection.waitForConnected(ctx.signal),
      'awarenessStorage.update': ({ awareness, origin }) =>
        this.awarenessStorage.update(awareness, origin),
      'awarenessStorage.subscribeUpdate': docId =>
        new Observable(subscriber => {
          return this.awarenessStorage.subscribeUpdate(
            docId,
            (update, origin) => {
              subscriber.next({
                type: 'awareness-update',
                awareness: update,
                origin,
              });
            },
            () => {
              const currentCollectId = collectId++;
              const promise = new Promise<AwarenessRecord | null>(resolve => {
                collectJobs.set(currentCollectId.toString(), awareness => {
                  resolve(awareness);
                  collectJobs.delete(currentCollectId.toString());
                });
              });
              return promise;
            }
          );
        }),
      'awarenessStorage.collect': ({ collectId, awareness }) =>
        collectJobs.get(collectId)?.(awareness),
      'awarenessStorage.waitForConnected': (_, ctx) =>
        this.awarenessStorage.connection.waitForConnected(ctx.signal),
      'docSync.workspaceState': () => this.docSync.workspaceState$,
      'docSync.createDoc': ({ docId, initialUpdate }) =>
        this.docSync.createDoc(docId, initialUpdate),
      'docSync.refreshWorkspaceState': () =>
        this.docSync.refreshWorkspaceState(),
      'docSync.state': () => this.docSync.state$,
      'docSync.docState': docId =>
        new Observable(subscriber => {
          const subscription = this.docSync
            .docState$(docId)
            .subscribe(state => {
              subscriber.next(state);
            });
          return () => subscription.unsubscribe();
        }),
      'docSync.addPriority': ({ docId, priority }) =>
        new Observable(() => {
          const undo = this.docSync.addPriority(docId, priority);
          return () => undo();
        }),
      'docSync.waitForSynced': (docId, ctx) =>
        this.docSync.waitForSynced(docId ?? undefined, ctx.signal),
      'docSync.resetSync': () => this.docSync.resetSync(),
      'blobSync.state': () => this.blobSync.state$,
      'blobSync.blobState': blobId => this.blobSync.blobState$(blobId),
      'blobSync.downloadBlob': key => this.blobSync.downloadBlob(key),
      'blobSync.registerSource': source => this.blobSync.registerSource(source),
      'blobSync.unregisterSource': source =>
        this.blobSync.unregisterSource(source),
      'blobSync.uploadBlob': ({ blob, force }) =>
        this.blobSync.uploadBlob(blob, force),
      'blobSync.fullDownload': peerId =>
        new Observable(subscriber => {
          const abortController = new AbortController();
          this.blobSync
            .fullDownload(peerId ?? undefined, abortController.signal)
            .then(() => {
              subscriber.next();
              subscriber.complete();
            })
            .catch(error => {
              subscriber.error(error);
            });
          return () => abortController.abort(MANUALLY_STOP);
        }),
      'awarenessSync.update': ({ awareness, origin }) =>
        this.awarenessSync.update(awareness, origin),
      'awarenessSync.subscribeUpdate': docId =>
        new Observable(subscriber => {
          return this.awarenessSync.subscribeUpdate(
            docId,
            (update, origin) => {
              subscriber.next({
                type: 'awareness-update',
                awareness: update,
                origin,
              });
            },
            () => {
              const currentCollectId = collectId++;
              const promise = new Promise<AwarenessRecord | null>(resolve => {
                collectJobs.set(currentCollectId.toString(), awareness => {
                  resolve(awareness);
                  collectJobs.delete(currentCollectId.toString());
                });
              });
              subscriber.next({
                type: 'awareness-collect',
                collectId: currentCollectId.toString(),
              });
              return promise;
            }
          );
        }),
      'awarenessSync.collect': ({ collectId, awareness }) =>
        collectJobs.get(collectId)?.(awareness),
      'indexerSync.docTitles': () => this.indexerSync.docTitles$,
      'indexerSync.state': () => this.indexerSync.state$,
      'indexerSync.docState': (docId: string) =>
        this.indexerSync.docState$(docId),
      'indexerSync.addPriority': ({ docId, priority }) =>
        new Observable(() => {
          const undo = this.indexerSync.addPriority(docId, priority);
          return () => undo();
        }),
      'indexerSync.waitForCompleted': (_, ctx) =>
        this.indexerSync.waitForCompleted(ctx.signal),
      'indexerSync.waitForDocCompleted': (docId: string, ctx) =>
        this.indexerSync.waitForDocCompleted(docId, ctx.signal),
      'indexerSync.aggregate': ({ table, query, field, options }) =>
        this.indexerSync.aggregate(table, query, field, options),
      'indexerSync.search': ({ table, query, options }) =>
        this.indexerSync.search(table, query, options),
      'indexerSync.subscribeSearch': ({ table, query, options }) =>
        this.indexerSync.search$(table, query, options),
      'indexerSync.subscribeAggregate': ({ table, query, field, options }) =>
        this.indexerSync.aggregate$(table, query, field, options),
      'sync.enableBatterySaveMode': () => this.enableBatterySaveMode(),
      'sync.disableBatterySaveMode': () => this.disableBatterySaveMode(),
      'sync.pauseSync': () => this.pauseSync(),
      'sync.resumeSync': async () => {
        this.resumeSync();
        await this.docSync.refreshWorkspaceState();
      },
    });
  }
}

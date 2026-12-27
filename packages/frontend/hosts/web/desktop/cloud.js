import {
  createWebCredentialVault,
  createWebSocketDriver,
  getVaultRevision,
  readCookieValue,
} from '../src/cloud-transport.js';
import {
  createIdbWorkspaceStorage,
  createReplicatorLease,
  formatIdbName,
  persistLocalWorkspaceCopy,
} from '../src/idb-storage.js';

/**
 * @param {any} env
 * @param {string} origin
 * @param {LockManager | undefined} locks
 * @param {() => Promise<void>} flush
 * @param {{
 *   openReplica: (
 *     shellId: string,
 *     workspaceId: string,
 *     dbName: string,
 *     replicaStore?: {
 *       flush?: () => Promise<boolean | void>,
 *       committedWrites?: () => number,
 *     }
 *   ) => void,
 *   closeReplica: (shellId: string, dbName: string) => void,
 *   forgetStore: (dbName: string) => Promise<void>,
 * }} [search] The block search, which reads the replica store of a workspace.
 */
const closingWorkspaces = new WeakMap();

export function createDesktopCloud(env, origin, locks, flush, search) {
  const vault = createWebCredentialVault({
    indexedDB: env.indexedDB,
    locks,
    origin,
  });
  const driver = createWebSocketDriver({
    origin,
    WebSocketImpl: env.WebSocket,
  });
  const cookieAccount = () => readCookieValue('affine_user_id', env.document);
  const profileStore = (userId, id) =>
    createIdbWorkspaceStorage({
      flavour: userId ? 'affine-cloud' : 'local',
      type: 'workspace',
      id,
      account: userId ? { origin, userId } : undefined,
      indexedDB: env.indexedDB,
      BroadcastChannelImpl: env.BroadcastChannel,
    });
  const auth = env.__AFFINE_WEB_AUTH__;
  const workspaceNamesKey = userId =>
    `affine:desktop:workspace-names:${origin}:${userId}`;
  const lastWorkspaceKey = `affine:desktop:last-cloud-workspace:${origin}`;
  const isForbiddenNameKey = key =>
    key === '__proto__' || key === 'constructor' || key === 'prototype';
  const readWorkspaceNames = userId => {
    const clean = Object.create(null);
    if (!userId || !env.localStorage) return clean;
    try {
      const raw = env.localStorage.getItem(workspaceNamesKey(userId));
      if (!raw) return clean;
      const parsed = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        return clean;
      }
      for (const [key, value] of Object.entries(parsed)) {
        if (!isForbiddenNameKey(key) && typeof value === 'string') {
          clean[key] = value;
        }
      }
      return clean;
    } catch {
      return clean;
    }
  };
  let pendingFlow;
  let cancelFlow;
  // The shell drains the frames of every replica when the wake runs. Frames that arrive before
  // it runs share one wake.
  let wake;
  let wakeQueued = false;
  const queueWake = () => {
    if (wakeQueued || !wake) return;
    wakeQueued = true;
    queueMicrotask(() => {
      wakeQueued = false;
      wake?.();
    });
  };

  return {
    vault: { ...vault, revision: getVaultRevision },
    cookieAccount,
    async readProfileRoot(userId, id) {
      const storage = profileStore(userId, id);
      try {
        return (await storage.getDocsByIdsRaw([id])).get(id) ?? [];
      } finally {
        storage.close();
      }
    },
    async readProfileBlob(userId, id, key) {
      const storage = profileStore(userId, id);
      try {
        return (await storage.getBlob(key))?.data ?? null;
      } finally {
        storage.close();
      }
    },
    /** @param {() => void} callback */
    setWake(callback) {
      wake = callback;
    },
    loadWorkspaceNames(userId) {
      return Object.entries(readWorkspaceNames(userId)).filter(
        ([id, name]) =>
          typeof id === 'string' &&
          id.length > 0 &&
          !isForbiddenNameKey(id) &&
          typeof name === 'string' &&
          name.trim().length > 0
      );
    },
    saveWorkspaceName(userId, id, name) {
      if (!userId || !id || isForbiddenNameKey(id) || !env.localStorage) return;
      const trimmed = typeof name === 'string' ? name.trim().slice(0, 256) : '';
      if (!trimmed) return;
      try {
        const current = readWorkspaceNames(userId);
        current[id] = trimmed;
        const entries = Object.entries(current).slice(-256);
        env.localStorage.setItem(
          workspaceNamesKey(userId),
          JSON.stringify(Object.fromEntries(entries))
        );
      } catch {
        // Private mode or full storage keeps the session working in memory.
      }
    },
    removeWorkspaceName(userId, id) {
      if (!userId || !id || isForbiddenNameKey(id) || !env.localStorage) return;
      try {
        const current = readWorkspaceNames(userId);
        if (!(id in current)) return;
        delete current[id];
        const entries = Object.entries(current);
        if (entries.length === 0) {
          env.localStorage.removeItem(workspaceNamesKey(userId));
        } else {
          env.localStorage.setItem(
            workspaceNamesKey(userId),
            JSON.stringify(Object.fromEntries(entries))
          );
        }
      } catch {
        // Ignore storage errors in restricted browser contexts.
      }
    },
    clearWorkspaceNames(userId) {
      if (!userId || !env.localStorage) return;
      try {
        env.localStorage.removeItem(workspaceNamesKey(userId));
      } catch {
        // Ignore storage removal errors in restricted browser contexts.
      }
    },
    /**
     * The record of the last cloud workspace that the shell opened (origin, user and workspace
     * IDs, no credential), or `null`.
     */
    loadLastWorkspace() {
      try {
        return env.localStorage?.getItem(lastWorkspaceKey) ?? null;
      } catch {
        return null;
      }
    },
    /** @param {string | null | undefined} value */
    saveLastWorkspace(value) {
      try {
        if (typeof value === 'string' && value) {
          env.localStorage?.setItem(lastWorkspaceKey, value);
        } else {
          env.localStorage?.removeItem(lastWorkspaceKey);
        }
      } catch {
        // Private mode or full storage keeps the old record.
      }
    },
    waitForSync: () => new Promise(resolve => env.setTimeout(resolve, 250)),
    localCopy: {
      persist: (id, docs, blobs) =>
        persistLocalWorkspaceCopy(id, docs, blobs, env),
    },
    async openOAuth(url, state) {
      const endpoint = new URL(url);
      if (!['http:', 'https:'].includes(endpoint.protocol)) {
        throw new Error('Invalid authorization URL');
      }
      await flush();
      cancelFlow?.();
      pendingFlow = state;
      cancelFlow = await auth?.registerFlow({ kind: 'oauth', state });
      if (!cancelFlow) {
        pendingFlow = undefined;
        throw new Error('Cannot register the authorization flow');
      }
      env.open(endpoint.href, '_blank', 'noopener');
    },
    listenAuth(accepts, callback) {
      auth?.listen(
        hint =>
          pendingFlow !== undefined &&
          hint.state === pendingFlow &&
          accepts(hint),
        async payload => {
          await callback(payload);
          cancelFlow?.();
          cancelFlow = undefined;
          pendingFlow = undefined;
        }
      );
    },
    /**
     * Opens the replica store of workspace `id`. The shell shows the
     * workspace as `shellId`, which differs between accounts.
     *
     * @param {string} server
     * @param {string} userId
     * @param {string} id
     * @param {string} [shellId]
     */
    async openWorkspace(server, userId, id, shellId = id) {
      if (server !== origin) throw new Error('Workspace origin changed');
      const options = {
        flavour: 'affine-cloud',
        type: 'workspace',
        id,
        account: { origin, userId },
        indexedDB: env.indexedDB,
        BroadcastChannelImpl: env.BroadcastChannel,
      };
      const factory = env.indexedDB ?? globalThis.indexedDB;
      const dbName = formatIdbName(options);
      let closing = closingWorkspaces.get(factory);
      if (!closing) closingWorkspaces.set(factory, (closing = new Map()));
      await closing.get(dbName)?.();
      const writer = env.crypto.randomUUID();
      let version = 0;
      let storageError;
      let docsRevision = 0;
      const storageEvents = [];
      const present = new Set();
      const storage = createIdbWorkspaceStorage({
        ...options,
        desktopReplica: true,
        onDocWriteFailure(error, ops) {
          storageError = error;
          for (const op of ops) {
            if (op.writeSeq !== undefined) {
              storageEvents.push([op.docId, op.writeSeq, null, false]);
            }
          }
          queueWake();
        },
        onDocOpsCommitted(ops, superseded) {
          for (const op of superseded) {
            if (op.writeSeq !== undefined) {
              storageEvents.push([
                op.docId,
                op.writeSeq,
                null,
                false,
                'superseded',
                !!op.supersededByDelete,
              ]);
            }
          }
          if (
            ops.some(
              op =>
                op.pendingWrite || 'delete' in op || 'acknowledgedWrites' in op
            )
          ) {
            signalDocs();
          }
          for (const op of ops) {
            if ('invalidateCatalog' in op) {
              catalogEpoch = op.nextCatalogEpoch;
              for (const [id, epoch] of op.nextDocCatalogEpochs) {
                const [generation, , deleted] = fences.get(id) ?? [];
                fences.set(id, [generation, epoch, deleted]);
              }
            }
            if (op.delete) present.delete(op.docId);
            else if (op.bin?.byteLength) present.add(op.docId);
            if (op.nextDocEpoch !== undefined) {
              fences.set(op.docId, [
                op.nextDocEpoch,
                fences.get(op.docId)?.[1] ?? 0,
                false,
              ]);
            }
            if (op.writeSeq !== undefined) {
              storageEvents.push([
                op.docId,
                op.writeSeq,
                op.pendingWrite ?? null,
                true,
              ]);
            }
            if (op.catalogTicket !== undefined) op.applied = true;
          }
          queueWake();
        },
      });
      let initial;
      try {
        await storage.open();
        initial = await storage.readDesktopReplica();
        for (const id of initial.presentDocIds) present.add(id);
      } catch (error) {
        storage.close();
        throw error;
      }
      const fences = initial.fences;
      let catalogEpoch = initial.catalogEpoch;
      let blobUploadRevision = 0;
      let blobCatalogRevision = 0;
      const wakeBlobUploads = () => {
        blobUploadRevision = (blobUploadRevision + 1) >>> 0;
        queueWake();
      };
      const bumpBlobCatalog = () => {
        blobCatalogRevision = (blobCatalogRevision + 1) >>> 0;
        queueWake();
      };
      const changes = new Set();
      const signalDocs = () => {
        docsRevision += 1;
        queueWake();
      };
      const unsubscribeChanges = storage.subscribeChanges(
        ({
          blobsUpdated,
          blobsPrefetched = [],
          blobsDeleted,
          docsUpdated,
          docsDeleted,
          markersUpdated = [],
        }) => {
          if (blobsUpdated.length) wakeBlobUploads();
          if (
            blobsUpdated.length ||
            blobsPrefetched.length ||
            blobsDeleted.length
          ) {
            bumpBlobCatalog();
          }
          for (const doc of docsUpdated) {
            present.add(doc);
            changes.add(doc);
          }
          for (const doc of docsDeleted) {
            present.delete(doc);
            changes.add(doc);
          }
          for (const doc of markersUpdated) changes.add(doc);
          if (docsUpdated.length || docsDeleted.length || markersUpdated.length)
            signalDocs();
        }
      );
      const wakeOnNetworkChange = () => queueWake();
      const targetGlobal = env.window ?? env;
      targetGlobal?.addEventListener?.('online', wakeOnNetworkChange);
      targetGlobal?.addEventListener?.('offline', wakeOnNetworkChange);
      const netConn = env.navigator?.connection;
      netConn?.addEventListener?.('change', wakeOnNetworkChange);
      // A new leader may send the writes that waited: wake the shell at once.
      const lease = createReplicatorLease({
        dbName,
        locks,
        onLeadershipChange() {
          signalDocs();
          wakeBlobUploads();
        },
      });
      let socket;
      let generation = 0;
      let events = [];
      let closed = false;
      let discarded = false;
      let readSequence = 0;
      const docReads = new Map();
      let writing = false;
      let replay = false;
      let committedWrites = 0;
      const writes = [];
      const catalogOps = new Map();
      const catalogResults = [];
      /** @type {Array<() => void>} */
      const flushWaiters = [];
      const settleFlush = () => {
        if (writing) return;
        const waiters = flushWaiters.splice(0);
        for (const resolve of waiters) resolve();
      };
      const advanceWrites = () => {
        if (discarded || writing || !writes.length) {
          settleFlush();
          return;
        }
        let commit;
        try {
          commit = replay
            ? storage.retryPausedWrites()
            : storage.writeDocOpsNow(writes[0]);
        } catch (error) {
          storageError = error;
          settleFlush();
          return;
        }
        if (!commit) {
          settleFlush();
          return;
        }
        writing = true;
        void commit.then(
          () => {
            if (discarded) return;
            const batch = writes.shift();
            for (const op of batch) {
              if (op.catalogTicket === undefined) continue;
              catalogOps.delete(op.catalogTicket);
              catalogResults.push([
                op.catalogTicket,
                op.applied === true && !op.cancelled,
              ]);
              if (!op.applied && !op.cancelled) {
                changes.add(op.docId);
                signalDocs();
              }
            }
            committedWrites += 1;
            storageError = undefined;
            writing = false;
            replay = false;
            queueWake();
            advanceWrites();
          },
          error => {
            storageError = error;
            writing = false;
            replay = error?.name === 'QuotaExceededError';
            settleFlush();
          }
        );
      };
      const flushWrites = () => {
        advanceWrites();
        if (!writing) return Promise.resolve();
        return new Promise(resolve => {
          flushWaiters.push(resolve);
        });
      };
      search?.openReplica(shellId, id, dbName, {
        flush: flushWrites,
        committedWrites: () => committedWrites,
      });
      const disconnect = () => {
        generation++;
        events.length = 0;
        const prior = socket;
        socket = undefined;
        prior?.close();
      };
      const releaseStore = () => {
        lease.release();
        unsubscribeChanges();
        targetGlobal?.removeEventListener?.('online', wakeOnNetworkChange);
        targetGlobal?.removeEventListener?.('offline', wakeOnNetworkChange);
        netConn?.removeEventListener?.('change', wakeOnNetworkChange);
        storage.close();
      };
      const retire = () => {
        closed = true;
        docReads.clear();
        disconnect();
        search?.closeReplica(shellId, dbName);
      };
      let draining;
      const drain = () => {
        draining ??= flushWrites()
          .then(() => {
            if (discarded) return;
            if (writes.length)
              throw (
                storageError ?? new Error('Workspace changes are still pending')
              );
            if (closing.get(dbName) === drain) closing.delete(dbName);
            releaseStore();
          })
          .finally(() => {
            draining = undefined;
          });
        return draining;
      };
      const close = () => {
        if (closed) return;
        retire();
        if (!writes.length) {
          releaseStore();
          return;
        }
        closing.set(dbName, drain);
        void drain().catch(error =>
          console.error('Could not save the closing workspace', error)
        );
      };
      return {
        connect(url) {
          disconnect();
          if (cookieAccount() !== userId) throw new Error('Session changed');
          const current = generation;
          const push = value => {
            if (generation !== current) return;
            events.push(value);
            queueWake();
          };
          socket = driver.connect(url, {
            onOpen: () => push(undefined),
            onText: push,
            onBinary: push,
            onClose: () => push(null),
          });
        },
        disconnect,
        close,
        async discard() {
          if (!closed) retire();
          discarded = true;
          if (closing.get(dbName) === drain) closing.delete(dbName);
          releaseStore();
          writing = false;
          settleFlush();
          // The search worker lets the store go before the deletion.
          await search?.forgetStore(dbName).catch(error => {
            console.warn('The workspace search index stayed', error);
          });
          await new Promise((resolve, reject) => {
            const request = env.indexedDB.deleteDatabase(dbName);
            request.onsuccess = () => resolve();
            request.onerror = () => reject(request.error);
            request.onblocked = () =>
              reject(new Error('Workspace store is open'));
          });
        },
        events() {
          const batch = events;
          events = [];
          return batch;
        },
        sendText(text) {
          if (cookieAccount() !== userId) throw new Error('Session changed');
          socket.sendText(text);
        },
        sendBinary(bytes) {
          if (cookieAccount() !== userId) throw new Error('Session changed');
          socket.sendBinary(bytes);
        },
        canWrite: lease.canReplicateWrites,
        frames() {
          const frames = [...initial.frames];
          initial.frames.clear();
          return frames;
        },
        unpushedDocs: () => [...initial.pending.keys()],
        pendingDeletes: () => [...initial.deleted.keys()],
        pulledClocks: () => [...initial.pulled],
        hasDoc: docId => present.has(docId),
        docsRevision: () => docsRevision,
        changedDocs() {
          const ids = [...changes];
          changes.clear();
          return ids;
        },
        async loadDoc(docId) {
          const request = ++readSequence;
          docReads.set(docId, request);
          const current = () => !closed && docReads.get(docId) === request;
          try {
            const [result] = await storage.readDesktopDocs([docId]);
            return current()
              ? [
                  result.frames,
                  result.writes,
                  result.deletes,
                  !!result.tombstone,
                ]
              : null;
          } catch (error) {
            if (current()) throw error;
            return null;
          } finally {
            if (current()) docReads.delete(docId);
          }
        },
        async loadDocs(docIds) {
          const result = await storage.readDesktopDocs(docIds);
          return result.map(doc => [
            doc.frames,
            doc.writes,
            doc.deletes,
            !!doc.tombstone,
          ]);
        },
        async listPendingDocs() {
          if (closed) throw new Error('Workspace store is closed');
          const pending = await storage.listDesktopPending();
          if (closed) throw new Error('Workspace store is closed');
          return [...pending.keys()];
        },
        async scanDocMarkers() {
          const pending = await storage.listDesktopPending(true);
          if (closed) throw new Error('Workspace store is closed');
          return [...pending].map(([id, marker]) => [
            id,
            [...marker.writes],
            [...marker.deletes],
            !!marker.tombstone,
          ]);
        },
        desktopRevision: () => storage.desktopRevision(),
        storageFailed: () => Boolean(storageError),
        hasPendingStorage: () => writes.length > 0,
        committedWrites: () => committedWrites,
        pendingWrites: () => writes.length,
        takeStorageEvents: () => storageEvents.splice(0),
        takeCatalogResults: () => catalogResults.splice(0),
        cancelCatalog(ticket) {
          const op = catalogOps.get(ticket);
          if (op) op.cancelled = true;
        },
        flushWrites,
        persist(ops, acknowledged = [], acknowledgedDeletes = []) {
          if (closed) throw new Error('Workspace store is closed');
          const batch = ops.map(op => {
            if ('blobKey' in op || 'blobReceipt' in op) {
              return { ...op, blobPeer: origin };
            }
            const [docEpoch = 0, docCatalogEpoch = 0] =
              fences.get(op.docId) ?? [];
            if (op.catalogTicket !== undefined) {
              const tagged = { ...op, docEpoch, docCatalogEpoch, catalogEpoch };
              catalogOps.set(op.catalogTicket, tagged);
              return tagged;
            }
            if (op.delete || op.local) {
              return { ...op, docEpoch, pendingWrite: [writer, ++version] };
            }
            return { ...op, docEpoch };
          });
          for (const [docId, acknowledgedWrites] of acknowledged) {
            batch.push({ docId, acknowledgedWrites });
          }
          for (const [docId, acknowledgedWrites] of acknowledgedDeletes) {
            batch.push({ docId, acknowledgedWrites, deleteReceipt: true });
          }
          if (batch.length) writes.push(batch);
          advanceWrites();
        },
        async readBlobs() {
          const blobs = await storage.getAllBlobRecords();
          return blobs.map(({ key, mime, data }) => [key, mime, data]);
        },
        async readBlob(key) {
          return (await storage.getBlob(key))?.data ?? null;
        },
        async writeProfileBlob(key, mime, data, downloaded) {
          if (closed || cookieAccount() !== userId) {
            throw new Error('Session changed');
          }
          await storage.writeDocOpsNow([
            {
              blobKey: key,
              mime,
              data: new Uint8Array(data),
              blobPeer: origin,
              blobSync: downloaded ? 'uploaded' : 'pending',
            },
          ]);
          wakeBlobUploads();
          bumpBlobCatalog();
        },
        async pendingBlobUploads() {
          const blobs = await storage.listPendingBlobUploads(origin);
          return blobs.map(({ key, mime, data }) => [key, mime, data]);
        },
        async listBlobSizes() {
          return storage.listBlobSizes();
        },
        async writePrefetchedBlobs(blobs) {
          if (closed) {
            return { written: [], skipped: [], quotaExceeded: false };
          }
          return storage.writePrefetchedBlobs(blobs, origin);
        },
        async readDocFramesBatch(docIds) {
          const map = await storage.getDocsByIdsRaw(docIds);
          return [...map.entries()];
        },
        async estimateStorageQuota() {
          try {
            const estimate = env.navigator?.storage?.estimate;
            if (typeof estimate !== 'function') return null;
            const res = await estimate.call(env.navigator.storage);
            const quota = Number(res?.quota);
            const usage = Number(res?.usage);
            if (
              !Number.isFinite(quota) ||
              quota <= 0 ||
              !Number.isFinite(usage) ||
              usage < 0
            ) {
              return null;
            }
            return [usage, quota];
          } catch {
            return null;
          }
        },
        blobUploadRevision: () => blobUploadRevision,
        blobCatalogRevision: () => blobCatalogRevision,
      };
    },
  };
}

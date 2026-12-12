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
      const writer = env.crypto.randomUUID();
      let version = 0;
      const localVersions = new Map();
      const localDeletes = new Map();
      let storageError;
      const storage = createIdbWorkspaceStorage({
        ...options,
        desktopReplica: true,
        onDocWriteFailure(error) {
          storageError = error;
        },
      });
      let frames;
      let pending;
      let deleted;
      try {
        await storage.open();
        ({ frames, pending, deleted } = await storage.readDesktopReplica());
      } catch (error) {
        storage.close();
        throw error;
      }
      const dbName = formatIdbName(options);
      let blobUploadRevision = 0;
      const wakeBlobUploads = () => {
        blobUploadRevision = (blobUploadRevision + 1) >>> 0;
        queueWake();
      };
      const unsubscribeBlobChanges = storage.subscribeChanges(
        ({ blobsUpdated }) => {
          if (blobsUpdated.length) wakeBlobUploads();
        }
      );
      // A new leader may send the writes that waited: wake the shell at once.
      const lease = createReplicatorLease({
        dbName,
        locks,
        onLeadershipChange: wakeBlobUploads,
      });
      let socket;
      let generation = 0;
      let events = [];
      let closed = false;
      let writing = false;
      let replay = false;
      let committedWrites = 0;
      const writes = [];
      /** @type {Array<() => void>} */
      const flushWaiters = [];
      const settleFlush = () => {
        if (writing && !closed) return;
        const waiters = flushWaiters.splice(0);
        for (const resolve of waiters) resolve();
      };
      const advanceWrites = () => {
        if (closed || writing || !writes.length) {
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
            writes.shift();
            committedWrites += 1;
            storageError = undefined;
            writing = false;
            replay = false;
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
        if (closed || !writing) return Promise.resolve();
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
      const close = () => {
        closed = true;
        settleFlush();
        disconnect();
        lease.release();
        unsubscribeBlobChanges();
        storage.close();
        search?.closeReplica(shellId, dbName);
      };
      const acknowledge = (batch, ids, initial, versions, deleteReceipt) => {
        for (const docId of ids) {
          const known = initial.get(docId) ?? [];
          const localVersion = versions.get(docId);
          batch.push({
            docId,
            acknowledgedWrites:
              localVersion === undefined
                ? known
                : [...known, [writer, localVersion]],
            ...(deleteReceipt ? { deleteReceipt: true } : {}),
          });
          versions.delete(docId);
          initial.delete(docId);
        }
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
          close();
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
          const initial = [...frames];
          frames.clear();
          return initial;
        },
        unpushedDocs() {
          return [...pending.keys()];
        },
        pendingDeletes() {
          return [...deleted.keys()];
        },
        storageFailed: () => Boolean(storageError),
        hasPendingStorage: () => writes.length > 0,
        persist(ops, acknowledged, acknowledgedDeletes = []) {
          const batch = ops.map(op => {
            // The upload state of a blob belongs to the server of the replica.
            if ('blobKey' in op || 'blobReceipt' in op) {
              return { ...op, blobPeer: origin };
            }
            if (op.delete) {
              localVersions.delete(op.docId);
              pending.delete(op.docId);
              version += 1;
              localDeletes.set(op.docId, version);
              return { ...op, pendingWrite: [writer, version] };
            }
            if (!op.local) return op;
            version += 1;
            localVersions.set(op.docId, version);
            return {
              docId: op.docId,
              bin: op.bin,
              pendingWrite: [writer, version],
            };
          });
          acknowledge(batch, acknowledged, pending, localVersions, false);
          acknowledge(batch, acknowledgedDeletes, deleted, localDeletes, true);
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
        },
        async pendingBlobUploads() {
          const blobs = await storage.listPendingBlobUploads(origin);
          return blobs.map(({ key, mime, data }) => [key, mime, data]);
        },
        blobUploadRevision: () => blobUploadRevision,
      };
    },
  };
}

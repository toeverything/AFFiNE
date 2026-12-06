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

export function createDesktopCloud(env, origin, locks, flush) {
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
  const auth = env.__AFFINE_WEB_AUTH__;
  let pendingFlow;
  let cancelFlow;

  return {
    vault: { ...vault, revision: getVaultRevision },
    cookieAccount,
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
    async openWorkspace(server, userId, id) {
      if (server !== origin) throw new Error('Workspace origin changed');
      const options = {
        flavour: 'affine-cloud',
        type: 'workspace',
        id,
        account: { origin, userId },
        indexedDB: env.indexedDB,
        BroadcastChannel: env.BroadcastChannel,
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
      const lease = createReplicatorLease({
        dbName: formatIdbName(options),
        locks,
      });
      let socket;
      let generation = 0;
      let events = [];
      let closed = false;
      let writing = false;
      let replay = false;
      const writes = [];
      const advanceWrites = () => {
        if (closed || writing || !writes.length) return;
        let commit;
        try {
          commit = replay
            ? storage.retryPausedWrites()
            : storage.writeDocOpsNow(writes[0]);
        } catch (error) {
          storageError = error;
          return;
        }
        if (!commit) return;
        writing = true;
        void commit.then(
          () => {
            writes.shift();
            storageError = undefined;
            writing = false;
            replay = false;
            advanceWrites();
          },
          error => {
            storageError = error;
            writing = false;
            replay = error?.name === 'QuotaExceededError';
          }
        );
      };
      const disconnect = () => {
        generation++;
        events.length = 0;
        const prior = socket;
        socket = undefined;
        prior?.close();
      };
      const close = () => {
        closed = true;
        disconnect();
        lease.release();
        storage.close();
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
            if (generation === current) events.push(value);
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
          await new Promise((resolve, reject) => {
            const request = env.indexedDB.deleteDatabase(
              formatIdbName(options)
            );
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
      };
    },
  };
}

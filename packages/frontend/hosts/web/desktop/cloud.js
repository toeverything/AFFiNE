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
        hint => hint.state === pendingFlow && accepts(hint),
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
      const storage = createIdbWorkspaceStorage(options);
      let initial;
      try {
        await storage.open();
        initial = [...(await storage.getAllDocsRaw())];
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
      let storageError;
      const disconnect = () => {
        generation++;
        events.length = 0;
        const prior = socket;
        socket = undefined;
        prior?.close();
      };
      const close = () => {
        disconnect();
        lease.release();
        storage.close();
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
          const frames = initial;
          initial = [];
          return frames;
        },
        persist(ops) {
          if (storageError) throw storageError;
          void storage.writeDocOpsNow(ops).catch(error => {
            storageError = error;
          });
        },
        async readBlobs() {
          const blobs = await storage.getAllBlobRecords();
          return blobs.map(({ key, mime, data }) => [key, mime, data]);
        },
      };
    },
  };
}

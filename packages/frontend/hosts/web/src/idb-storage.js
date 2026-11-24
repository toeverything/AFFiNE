// @ts-check

/**
 * Same-origin IndexedDB v3 (12-store) + V1 read-only fallback + BroadcastChannel
 * bridge for the zero-build Web Mobile thin host.
 *
 * Schema layout, store names, key paths, indexes, database naming
 * (`${flavour}:${type}:${id}`), channel naming (`idb:${dbName}`), and
 * `localStorage['affine-local-workspace']` semantics match AFFiNE 0.27.5
 * (`packages/common/nbstore/src/impls/idb/**` and
 * `packages/frontend/core/src/modules/workspace-engine/impls/local.ts`).
 * A cloud space with an account adds the account scope to the database name
 * (`formatIdbName`), so each server origin and user gets a database of its
 * own.
 */

export const IDB_SCHEMA_VERSION = 3;

export const IDB_STORE_NAMES = Object.freeze([
  'snapshots',
  'updates',
  'clocks',
  'peerClocks',
  'blobs',
  'blobData',
  'locks',
  'blobSync',
  'indexerMetadata',
  'indexerRecords',
  'invertedIndex',
  'indexerSync',
]);

export const LOCAL_WORKSPACE_LOCAL_STORAGE_KEY = 'affine-local-workspace';
export const LOCAL_WORKSPACE_CHANGED_CHANNEL = 'affine-local-workspace-changed';
export const V1_DOC_DB_NAME = 'affine-local';
export const V1_CONST_TIMESTAMP = new Date(1893456000000);

/**
 * The signed-in account of a cloud space: the server origin and the user ID.
 *
 * @typedef {Object} AccountScope
 * @property {string} origin
 * @property {string} userId
 */

/**
 * @typedef {Object} IdbSpaceOptions
 * @property {string} flavour
 * @property {'workspace' | 'userspace'} type
 * @property {string} id
 * @property {AccountScope} [account] The account of a cloud space. A cloud
 * space with an account gets a database of its own for each server origin
 * and user. Local spaces have no account.
 */

/**
 * @typedef {Object} PendingDocWrite
 * @property {string} docId
 * @property {Uint8Array} bin
 * @property {string} [editor]
 * @property {'create' | 'update'} [intent]
 * @property {string} [createForPeer]
 * @property {string} [origin]
 */

/**
 * Raw stored frames of a document, as `getDocRaw` reads them.
 *
 * @typedef {Object} RawDoc
 * @property {string} docId
 * @property {Uint8Array | null} snapshot
 * @property {Date | null} snapshotUpdatedAt
 * @property {Uint8Array[]} updates
 * @property {Array<Date | number>} updateTimes
 * @property {Date} timestamp
 */

/**
 * IDs of what one committed transaction changed, as the `changes` message on
 * the `idb:${dbName}` channel carries them.
 *
 * @typedef {Object} StorageChanges
 * @property {string[]} docsUpdated
 * @property {string[]} docsDeleted
 * @property {string[]} [markersUpdated]
 * @property {string[]} blobsUpdated
 * @property {string[]} [blobsPrefetched]
 * @property {string[]} blobsDeleted
 * @property {boolean} watermarksUpdated
 */

/**
 * Returns the canonical origin of a server URL: the lower-case scheme and
 * host, and the port only when it is not the default port of the scheme. The
 * path, query, and fragment do not change the result. A URL with a user name
 * or password is not a server origin.
 *
 * @param {string} origin An `http:` or `https:` URL.
 * @returns {string}
 */
export function canonicalizeOrigin(origin) {
  let url;
  try {
    url = new URL(String(origin));
  } catch {
    throw new TypeError(`Server origin ${origin} is not a valid URL`);
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw new TypeError(`Server origin ${origin} must use http or https`);
  }
  if (url.username || url.password) {
    throw new TypeError('A server origin must not contain credentials');
  }
  return url.origin;
}

/**
 * Formats the key of an account: the canonical server origin and the user
 * ID, each URI-encoded and joined with `@`. Two accounts have the same key
 * only when they have the same canonical origin and the same user ID.
 *
 * @param {AccountScope} account
 * @returns {string}
 */
export function formatAccountScope(account) {
  if (!account || typeof account.userId !== 'string' || !account.userId) {
    throw new TypeError('An account scope needs a user ID');
  }
  return `${encodeURIComponent(canonicalizeOrigin(account.origin))}@${encodeURIComponent(account.userId)}`;
}

/**
 * Formats the IndexedDB database name of a space. Without an account it is
 * the 0.27.5 name `${flavour}:${type}:${id}`. A cloud space with an account
 * gets `${flavour}@${accountScope}:${type}:${id}`, so two servers or two
 * users never share a database.
 *
 * @param {IdbSpaceOptions} opts
 * @returns {string}
 */
export function formatIdbName(opts) {
  if (!opts || !opts.flavour || !opts.type || !opts.id) {
    throw new TypeError('flavour, type, and id are required for IDB name');
  }
  if (!opts.account) {
    return `${opts.flavour}:${opts.type}:${opts.id}`;
  }
  if (opts.flavour === 'local') {
    throw new TypeError('A local space has no account scope');
  }
  return `${opts.flavour}@${formatAccountScope(opts.account)}:${opts.type}:${opts.id}`;
}

/**
 * Formats the name of the Web Locks API lock and the fallback
 * `BroadcastChannel` that elect the replicator tab of a database.
 *
 * @param {string} dbName
 * @returns {string}
 */
export function formatReplicatorLockName(dbName) {
  return `affine:replicator:${dbName}`;
}

/**
 * Formats the canonical 0.27.5 BroadcastChannel name for an IndexedDB database.
 *
 * @param {string} dbName
 * @returns {string}
 */
export function formatIdbChannelName(dbName) {
  return `idb:${dbName}`;
}

/**
 * Normalizes a parsed workspace ID list to an ordered array of strings.
 *
 * @param {unknown} raw
 * @returns {string[]}
 */
export function normalizeWorkspaceIds(raw) {
  if (!Array.isArray(raw)) {
    return [];
  }
  return raw.filter(item => typeof item === 'string' && item.length > 0);
}

/**
 * Deduplicates workspace IDs while preserving first-seen order.
 *
 * @param {string[]} ids
 * @returns {string[]}
 */
export function dedupeWorkspaceIds(ids) {
  return [...new Set(ids)];
}

function defaultLocalStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/**
 * Reads the ordered local workspace ID list strictly from same-origin
 * `localStorage['affine-local-workspace']`. Never scans `indexedDB.databases()`,
 * preventing deleted workspaces with leftover IDB files from resurrecting.
 *
 * @param {Pick<Storage, 'getItem'> | null | undefined} [storage]
 * @returns {string[]}
 */
export function getLocalWorkspaceIds(storage) {
  const resolved = storage === undefined ? defaultLocalStorage() : storage;
  if (!resolved || typeof resolved.getItem !== 'function') {
    return [];
  }
  try {
    const raw = resolved.getItem(LOCAL_WORKSPACE_LOCAL_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    return dedupeWorkspaceIds(normalizeWorkspaceIds(JSON.parse(raw)));
  } catch {
    return [];
  }
}

/**
 * Persists the ordered local workspace ID list to same-origin
 * `localStorage['affine-local-workspace']` and optionally notifies peer tabs.
 *
 * @param {string[] | ((ids: string[]) => string[])} idsOrUpdater
 * @param {Pick<Storage, 'getItem' | 'setItem'> | null | undefined} [storage]
 * @param {Pick<BroadcastChannel, 'postMessage'> | null} [notifyChannel]
 * @param {string | null} [changedId]
 * @returns {string[]}
 */
export function setLocalWorkspaceIds(
  idsOrUpdater,
  storage = globalThis.localStorage,
  notifyChannel = null,
  changedId = null
) {
  if (!storage || typeof storage.setItem !== 'function') {
    throw new Error('localStorage.setItem is unavailable for persistence');
  }
  const next =
    typeof idsOrUpdater === 'function'
      ? idsOrUpdater(getLocalWorkspaceIds(storage))
      : idsOrUpdater;
  const deduplicated = dedupeWorkspaceIds(normalizeWorkspaceIds(next));
  storage.setItem(
    LOCAL_WORKSPACE_LOCAL_STORAGE_KEY,
    JSON.stringify(deduplicated)
  );
  if (notifyChannel && typeof notifyChannel.postMessage === 'function') {
    notifyChannel.postMessage(changedId);
  }
  return deduplicated;
}

/**
 * Appends a local workspace ID if not already present.
 *
 * @param {string} workspaceId
 * @param {Pick<Storage, 'getItem' | 'setItem'> | null | undefined} [storage]
 * @param {Pick<BroadcastChannel, 'postMessage'> | null} [notifyChannel]
 * @returns {string[]}
 */
export function addLocalWorkspaceId(
  workspaceId,
  storage = globalThis.localStorage,
  notifyChannel = null
) {
  return setLocalWorkspaceIds(
    ids => [...ids, workspaceId],
    storage,
    notifyChannel,
    workspaceId
  );
}

/**
 * Removes a local workspace ID from `localStorage['affine-local-workspace']`.
 *
 * @param {string} workspaceId
 * @param {Pick<Storage, 'getItem' | 'setItem'> | null | undefined} [storage]
 * @param {Pick<BroadcastChannel, 'postMessage'> | null} [notifyChannel]
 * @returns {string[]}
 */
export function removeLocalWorkspaceId(
  workspaceId,
  storage = globalThis.localStorage,
  notifyChannel = null
) {
  return setLocalWorkspaceIds(
    ids => ids.filter(id => id !== workspaceId),
    storage,
    notifyChannel,
    workspaceId
  );
}

/**
 * Reads a same-origin preference value from `localStorage`.
 *
 * @param {string} key
 * @param {Pick<Storage, 'getItem'> | null | undefined} [storage]
 * @returns {string | null}
 */
export function getWebPreference(key, storage) {
  const resolved = storage === undefined ? defaultLocalStorage() : storage;
  if (!resolved || typeof resolved.getItem !== 'function') {
    return null;
  }
  try {
    return resolved.getItem(key);
  } catch {
    return null;
  }
}

/**
 * Writes or removes a same-origin preference value in `localStorage`.
 *
 * @param {string} key
 * @param {string | null | undefined} value
 * @param {Pick<Storage, 'setItem' | 'removeItem'> | null | undefined} [storage]
 */
export function setWebPreference(
  key,
  value,
  storage = globalThis.localStorage
) {
  if (value === null || value === undefined) {
    if (!storage || typeof storage.removeItem !== 'function') {
      throw new Error('localStorage.removeItem is unavailable for persistence');
    }
    storage.removeItem(key);
  } else {
    if (!storage || typeof storage.setItem !== 'function') {
      throw new Error('localStorage.setItem is unavailable for persistence');
    }
    storage.setItem(key, String(value));
  }
}

/**
 * Creates a default `peerClocks` record matching 0.27.5 `createPeerClock`.
 *
 * @param {string} peer
 * @param {string} docId
 */
export function createPeerClock(peer, docId) {
  return {
    peer,
    docId,
    clock: new Date(0),
    pulledClock: new Date(0),
    pushedClock: new Date(0),
  };
}

/**
 * Applies the frozen 0.27.5 v1 -> v2 -> v3 schema migrations creating all 12
 * object stores and their indexes.
 *
 * @param {IDBDatabase} db
 * @param {number} oldVersion
 */
export function upgradeIdbSchema(db, oldVersion) {
  const fromVersion = Number.isFinite(oldVersion) ? oldVersion : 0;

  if (fromVersion < 1) {
    const snapshots = db.createObjectStore('snapshots', {
      keyPath: 'docId',
      autoIncrement: false,
    });
    snapshots.createIndex('updatedAt', 'updatedAt', { unique: false });

    const updates = db.createObjectStore('updates', {
      keyPath: ['docId', 'createdAt'],
      autoIncrement: false,
    });
    updates.createIndex('docId', 'docId', { unique: false });

    const clocks = db.createObjectStore('clocks', {
      keyPath: 'docId',
      autoIncrement: false,
    });
    clocks.createIndex('timestamp', 'timestamp', { unique: false });

    const peerClocks = db.createObjectStore('peerClocks', {
      keyPath: ['peer', 'docId'],
      autoIncrement: false,
    });
    peerClocks.createIndex('peer', 'peer', { unique: false });

    db.createObjectStore('blobs', {
      keyPath: 'key',
      autoIncrement: false,
    });

    db.createObjectStore('blobData', {
      keyPath: 'key',
      autoIncrement: false,
    });

    db.createObjectStore('locks', {
      keyPath: 'key',
      autoIncrement: false,
    });
  }

  if (fromVersion < 2) {
    const blobSync = db.createObjectStore('blobSync', {
      keyPath: ['peer', 'key'],
      autoIncrement: false,
    });
    blobSync.createIndex('peer', 'peer', { unique: false });
  }

  if (fromVersion < 3) {
    db.createObjectStore('indexerMetadata', {
      keyPath: 'key',
    });

    const indexRecordsStore = db.createObjectStore('indexerRecords', {
      autoIncrement: true,
    });
    indexRecordsStore.createIndex('table', 'table', { unique: false });
    indexRecordsStore.createIndex('id', ['table', 'id'], { unique: true });

    const invertedIndexStore = db.createObjectStore('invertedIndex', {
      autoIncrement: true,
    });
    invertedIndexStore.createIndex('key', ['table', 'key'], { unique: false });
    invertedIndexStore.createIndex('nid', 'nid', { unique: false });

    db.createObjectStore('indexerSync', {
      keyPath: 'docId',
      autoIncrement: false,
    });
  }
}

/**
 * Wraps a W3C `IDBRequest` into a Promise.
 *
 * @template T
 * @param {IDBRequest<T>} request
 * @returns {Promise<T>}
 */
function requestToPromise(request) {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () =>
      reject(request.error || new Error('IndexedDB request failed'));
  });
}

const WEB_DESKTOP_PENDING_PEER = 'web-desktop-pending';
const WEB_DESKTOP_CATALOG_PEER = 'web-desktop:catalog';
const WEB_DESKTOP_STATE_KEY = ['web-desktop:state', 'workspace'];

function scanUpdateTimes(updates, note) {
  const request = updates.openKeyCursor(null, 'prev');
  request.onsuccess = () => {
    const cursor = request.result;
    if (!cursor) return;
    const [id, time] = cursor.primaryKey;
    const ms = toDate(time).getTime();
    if (Number.isFinite(ms)) note(id, ms);
    // Date keys sort above numeric keys regardless of their timestamp.
    if (time instanceof Date) cursor.continue([id, Number.MAX_VALUE]);
    else if (typeof time === 'number') cursor.continue([id]);
    else cursor.continue([id, new Date(8.64e15)]);
  };
}

/** @typedef {{ docId: string, bin: Uint8Array, pendingWrite?: [string, number] } | { docId: string, delete: true, pendingWrite?: [string, number] } | { docId: string, acknowledgedWrites: [string, number][], deleteReceipt?: true } | { docId: string, catalogAt: number, bin?: Uint8Array, cancelled?: boolean } | { invalidateCatalog: string[], invalidateAll: boolean } | { blobKey: string, data: Uint8Array, mime?: string, blobPeer?: string, blobSync?: 'pending' | 'uploaded' } | { blobKey: string, removed: true } | { blobReceipt: string, blobPeer: string, uploadedAt: number }} DocOp */

/**
 * The part of a `DocOp` that changes the unacknowledged writers of its
 * document. It holds no frame.
 * @typedef {{ pendingWrite?: [string, number], delete?: true, acknowledgedWrites?: [string, number][], deleteReceipt?: boolean }} PendingMarkerOp
 */

/**
 * The unacknowledged writers and deleters of each document in a desktop
 * replica, as its `peerClocks` records of `WEB_DESKTOP_PENDING_PEER` hold
 * them. A document without one has no record.
 * @typedef {Map<string, { writes: Map<string, number>, deletes: Map<string, number>, tombstone?: boolean, docEpoch?: number, catalogEpoch?: number }>} PendingMarkers
 */

/**
 * @param {DocOp[]} ops
 * @returns {Map<string, PendingMarkerOp[]>} The marker changes of each document, in op order.
 */
function pendingMarkerOps(ops) {
  /** @type {Map<string, PendingMarkerOp[]>} */
  const byDoc = new Map();
  for (const op of ops) {
    if (
      !('docId' in op) ||
      'catalogAt' in op ||
      ('bin' in op && !op.pendingWrite)
    )
      continue;
    const changes = byDoc.get(op.docId) ?? [];
    if ('acknowledgedWrites' in op) {
      changes.push({
        acknowledgedWrites: op.acknowledgedWrites,
        deleteReceipt: op.deleteReceipt === true,
      });
    } else {
      changes.push({
        ...('delete' in op ? { delete: true } : {}),
        ...(op.pendingWrite ? { pendingWrite: op.pendingWrite } : {}),
      });
    }
    byDoc.set(op.docId, changes);
  }
  return byDoc;
}

/**
 * @param {PendingMarkers} markers
 * @param {Iterable<[string, PendingMarkerOp[]]>} byDoc
 */
function applyPendingMarkerOps(markers, byDoc) {
  for (const [docId, ops] of byDoc) {
    const { writes, deletes } = markers.get(docId) ?? {
      writes: new Map(),
      deletes: new Map(),
    };
    for (const op of ops) {
      if (op.delete) {
        writes.clear();
        if (op.pendingWrite) deletes.set(...op.pendingWrite);
      } else if (op.acknowledgedWrites) {
        const pending = op.deleteReceipt ? deletes : writes;
        for (const [writer, version] of op.acknowledgedWrites) {
          if (pending.get(writer) === version) pending.delete(writer);
        }
      } else if (op.pendingWrite) {
        writes.set(...op.pendingWrite);
      }
    }
    markers.set(docId, { ...markers.get(docId), writes, deletes });
  }
}

/**
 * @param {IDBDatabase} conn
 * @returns {Promise<PendingMarkers>}
 */
async function readPendingMarkers(conn, includeTombstones = false) {
  const tx = conn.transaction('peerClocks', 'readonly');
  const [records] = await Promise.all([
    requestToPromise(
      tx
        .objectStore('peerClocks')
        .index('peer')
        .getAll(WEB_DESKTOP_PENDING_PEER)
    ),
    transactionDone(tx),
  ]);
  return new Map(
    records
      .filter(
        ({ writes, deletes, tombstone }) =>
          writes?.length || deletes?.length || (includeTombstones && tombstone)
      )
      .map(({ docId, writes, deletes, tombstone, docEpoch }) => [
        docId,
        {
          writes: new Map(writes ?? []),
          deletes: new Map(deletes ?? []),
          tombstone,
          docEpoch,
        },
      ])
  );
}

/** Delay between attempts of a `writeDocOpsNow` write that failed twice in a row. */
const WRITE_RETRY_MS = 250;

/**
 * Newest time (ms) of each document that the storage objects of this page
 * read or wrote, by database name. Connections of one page see each write at
 * once, before a `BroadcastChannel` message could arrive.
 * @type {Map<string, Map<string, number>>}
 */
const knownClocksByDb = new Map();

/**
 * Key range of every `updates` key `[docId, createdAt]` of `docId`. Key order
 * is number < Date < string < Array, so `[docId, []]` is above all of them.
 *
 * @param {string} docId
 */
function docKeys(docId) {
  return globalThis.IDBKeyRange.bound([docId], [docId, []]);
}

/**
 * Document ID prefixes of the tables that the first screen needs: the
 * workspace tables (`db$*`) and the user tables (`userdata$*`).
 */
const TABLE_DOC_PREFIXES = Object.freeze(['db$', 'userdata$']);

/** The account table of a userspace that holds the editor settings. */
const EDITOR_SETTING_DOC_ID = 'editorSetting';

/** Peer name prefix of the `peerClocks` records that keep `local_seq` acknowledgements. */
const LOCAL_SEQ_PEER_PREFIX = 'local-seq:';

/**
 * Builds the frames of each document from stored `clocks`, `snapshots`, and
 * `updates` records: the snapshot first, then the non-empty updates in time
 * order. Keeps only the documents with a positive time and calls `note` with
 * the time of each record.
 *
 * @param {Array<{ docId: string, timestamp: unknown }>} clocks
 * @param {Array<{ docId: string, updatedAt: unknown, bin?: Uint8Array }>} snapshots
 * @param {Array<{ docId: string, createdAt: unknown, bin?: Uint8Array }>} updates
 * Updates in primary key order.
 * @param {(docId: string, ms: number) => void} note
 * @returns {Map<string, Uint8Array[]>}
 */
function assembleDocFrames(clocks, snapshots, updates, note) {
  /** @type {Map<string, Uint8Array[]>} */
  const docs = new Map();
  /** @param {string} docId @param {ArrayBuffer | ArrayBufferView | null | undefined} bin */
  function appendFrame(docId, bin) {
    if (!bin?.byteLength) return;
    const frame =
      bin instanceof Uint8Array
        ? bin
        : ArrayBuffer.isView(bin)
          ? new Uint8Array(bin.buffer, bin.byteOffset, bin.byteLength)
          : new Uint8Array(bin);
    const frames = docs.get(docId);
    if (frames) frames.push(frame);
    else docs.set(docId, [frame]);
  }

  const positiveDocs = new Set();
  /** @param {string} docId @param {number} ms */
  function noteTime(docId, ms) {
    note(docId, ms);
    if (typeof docId === 'string' && Number.isFinite(ms) && ms > 0) {
      positiveDocs.add(docId);
    }
  }

  for (const clock of clocks) {
    noteTime(
      clock.docId,
      toDate(/** @type {Date} */ (clock.timestamp)).getTime()
    );
  }
  for (const snapshot of snapshots) {
    noteTime(
      snapshot.docId,
      toDate(/** @type {Date} */ (snapshot.updatedAt)).getTime()
    );
    appendFrame(snapshot.docId, snapshot.bin);
  }
  /** @type {Map<string, Array<{ ms: number, bin: Uint8Array }>>} */
  const updatesByDoc = new Map();
  for (const update of updates) {
    const ms = toDate(/** @type {Date} */ (update.createdAt)).getTime();
    noteTime(update.docId, ms);
    if (!update.bin?.byteLength) continue;
    const frames = updatesByDoc.get(update.docId);
    const entry = { ms, bin: update.bin };
    if (frames) frames.push(entry);
    else updatesByDoc.set(update.docId, [entry]);
  }
  // Updates arrive in primary key order. A stable sort keeps that order
  // when a numeric key and a Date key have the same time in milliseconds.
  for (const [docId, frames] of updatesByDoc) {
    frames.sort((a, b) => a.ms - b.ms);
    for (const { bin } of frames) appendFrame(docId, bin);
  }
  for (const docId of docs.keys()) {
    if (!positiveDocs.has(docId)) docs.delete(docId);
  }
  return docs;
}

/** Read one document with the same ordering and timestamp rule as a full scan. */
async function readDesktopFrames(tx, docId, noteClock) {
  const [clock, snapshot, updates, marker] = await Promise.all([
    requestToPromise(tx.objectStore('clocks').get(docId)),
    requestToPromise(tx.objectStore('snapshots').get(docId)),
    requestToPromise(tx.objectStore('updates').index('docId').getAll(docId)),
    requestToPromise(
      tx.objectStore('peerClocks').get([WEB_DESKTOP_PENDING_PEER, docId])
    ),
  ]);
  const writes = marker?.writes ?? [];
  const deletes = marker?.deletes ?? [];
  const tombstone = Boolean(marker?.tombstone) || deletes.length > 0;
  const frames = tombstone
    ? []
    : (assembleDocFrames(
        clock ? [clock] : [],
        snapshot ? [snapshot] : [],
        updates,
        noteClock
      ).get(docId) ?? []);
  return { frames, writes, deletes, ...(tombstone ? { tombstone: true } : {}) };
}

/**
 * Resolves when an IndexedDB transaction commits, or rejects when it aborts.
 *
 * @param {IDBTransaction} tx
 * @param {Error | DOMException} [abortError]
 * @returns {Promise<void>}
 */
function transactionDone(tx, abortError) {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onabort = () =>
      reject(
        tx.error ?? abortError ?? new Error('IndexedDB transaction aborted')
      );
  });
}

/**
 * Opens an AFFiNE v3 workspace IndexedDB database at frozen version 3.
 *
 * @param {IdbSpaceOptions} space
 * @param {{ indexedDB?: IDBFactory, createIfMissing?: boolean }} [env]
 * @returns {Promise<IDBDatabase>}
 */
export function openWorkspaceIdb(space, env = {}) {
  const factory = env.indexedDB || globalThis.indexedDB;
  if (!factory || typeof factory.open !== 'function') {
    return Promise.reject(new Error('IndexedDB is unavailable'));
  }
  const createIfMissing = env.createIfMissing !== false;
  const dbName = formatIdbName(space);
  return new Promise((resolve, reject) => {
    const req = factory.open(dbName, IDB_SCHEMA_VERSION);
    let abortedMissing = false;
    let rejected = false;
    req.onupgradeneeded = event => {
      const target = /** @type {IDBOpenDBRequest} */ (event.target || req);
      const oldVersion =
        typeof event.oldVersion === 'number' ? event.oldVersion : 0;
      if (!createIfMissing && oldVersion === 0) {
        abortedMissing = true;
        target.transaction?.abort();
        return;
      }
      upgradeIdbSchema(target.result, oldVersion);
    };
    req.onsuccess = () => {
      // A blocked request can still succeed after the old connection closes.
      if (rejected) {
        req.result?.close?.();
        return;
      }
      resolve(req.result);
    };
    req.onerror = () => {
      rejected = true;
      if (abortedMissing) {
        const notFound = /** @type {Error & { code?: string }} */ (
          new Error(`IndexedDB ${dbName} does not exist`)
        );
        notFound.code = 'IDB_NOT_FOUND';
        reject(notFound);
        return;
      }
      reject(req.error || new Error(`Failed to open IndexedDB ${dbName}`));
    };
    req.onblocked = () => {
      rejected = true;
      reject(new Error(`IndexedDB open blocked for ${dbName}`));
    };
  });
}

/**
 * Stores a complete local workspace copy in the existing v3 schema.
 *
 * @param {string} id
 * @param {Array<[string, Uint8Array]>} docs
 * @param {Array<[string, string, Uint8Array]>} blobs
 * @param {{ indexedDB?: IDBFactory }} [env]
 */
export async function persistLocalWorkspaceCopy(id, docs, blobs, env) {
  if (!id || !docs.some(([docId]) => docId === id)) {
    throw new Error('The local copy has no workspace root');
  }
  const db = await openWorkspaceIdb(
    { flavour: 'local', type: 'workspace', id },
    env
  );
  try {
    const tx = db.transaction(
      ['snapshots', 'clocks', 'blobs', 'blobData'],
      'readwrite'
    );
    let requestError;
    tx.onerror = event => {
      const error = event.target.error;
      if (error?.name !== 'AbortError') requestError ??= error;
    };
    const done = transactionDone(
      tx,
      new DOMException('The local copy transaction stopped.', 'AbortError')
    );
    try {
      const timestamp = new Date();
      const snapshots = tx.objectStore('snapshots');
      const clocks = tx.objectStore('clocks');
      for (const [docId, bin] of docs) {
        snapshots.add({ docId, bin, updatedAt: timestamp });
        clocks.add({ docId, timestamp });
      }
      const records = tx.objectStore('blobs');
      const dataStore = tx.objectStore('blobData');
      for (const [key, mime, data] of blobs) {
        records.add({
          key,
          mime,
          size: data.byteLength,
          createdAt: timestamp,
          deletedAt: null,
        });
        dataStore.add({ key, data });
      }
      await done;
    } catch (error) {
      try {
        tx.abort();
      } catch {
        // An IndexedDB request can already have aborted the transaction.
      }
      await done.catch(() => {});
      throw requestError ?? error;
    }
  } finally {
    db.close();
  }
}

/**
 * Normalizes a Date or numeric timestamp into a Date instance.
 *
 * @param {Date | number | string | null | undefined} value
 * @returns {Date}
 */
function toDate(value, fallbackMs = 0) {
  let d;
  if (value instanceof Date) {
    d = value;
  } else if (typeof value === 'number' || typeof value === 'string') {
    d = new Date(value);
  } else {
    return new Date(fallbackMs);
  }
  return Number.isFinite(d.getTime()) ? d : new Date(fallbackMs);
}

/**
 * Byte-for-byte equality check for two optional `Uint8Array` buffers.
 *
 * @param {Uint8Array | null | undefined} a
 * @param {Uint8Array | null | undefined} b
 * @returns {boolean}
 */
function bytesEqual(a, b) {
  if (a === b) {
    return true;
  }
  if (!a || !b || a.byteLength !== b.byteLength) {
    return false;
  }
  for (let i = 0; i < a.byteLength; i += 1) {
    if (a[i] !== b[i]) {
      return false;
    }
  }
  return true;
}

/**
 * Creates a same-origin IndexedDB v3 + `BroadcastChannel` storage bridge for a
 * workspace, matching AFFiNE 0.27.5 `IndexedDBDocStorage`,
 * `IndexedDBDocSyncStorage`, `IndexedDBBlobStorage`, `IndexedDBBlobSyncStorage`,
 * and `IndexedDBIndexerSyncStorage`.
 *
 * @param {IdbSpaceOptions & {
 *   indexedDB?: IDBFactory,
 *   BroadcastChannelImpl?: typeof BroadcastChannel,
 *   now?: () => number,
 *   mergeUpdates?: (updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array>,
 *   readonlyMode?: boolean,
 *   setTimeout?: typeof globalThis.setTimeout,
 *   clearTimeout?: typeof globalThis.clearTimeout,
 *   onDocWriteFailure?: (error: Error, ops: DocOp[]) => void,
 *   desktopReplica?: boolean,
 *   onDocOpsCommitted?: (ops: DocOp[], superseded: DocOp[]) => void,
 * }} options
 */
export function createIdbWorkspaceStorage(options) {
  const dbName = formatIdbName(options);
  const channelName = formatIdbChannelName(dbName);
  const now = options.now || (() => Date.now());
  let configuredMergeUpdates =
    typeof options.mergeUpdates === 'function' ? options.mergeUpdates : null;
  const readonlyMode = Boolean(options.readonlyMode);
  const BroadcastChannelCtor =
    options.BroadcastChannelImpl || globalThis.BroadcastChannel;

  /** @type {IDBDatabase | null} */
  let db = null;
  /** @type {Promise<IDBDatabase> | null} */
  let openPromise = null;
  let openGen = 0;
  /** @type {BroadcastChannel | null} */
  let channel = null;
  /** @type {Error | null} */
  let versionError = null;
  let closed = false;
  /** @type {Set<(update: any, origin?: string) => void>} */
  const updateListeners = new Set();
  /** @type {Set<(docId: string) => void>} */
  const deleteListeners = new Set();
  /** @type {Set<(changes: StorageChanges) => void>} */
  const changeListeners = new Set();
  /**
   * Newest time (ms) that a connection of this page read or wrote for each
   * document of the database, shared by every storage object of `dbName`.
   */
  let knownClockMs = knownClocksByDb.get(dbName);
  if (!knownClockMs) {
    knownClockMs = new Map();
    knownClocksByDb.set(dbName, knownClockMs);
  }
  /** @param {string} docId @param {number} ms */
  const noteClock = (docId, ms) =>
    knownClockMs.set(docId, Math.max(knownClockMs.get(docId) ?? 0, ms));
  const setTimer = options.setTimeout ?? globalThis.setTimeout;
  const clearTimer = options.clearTimeout ?? globalThis.clearTimeout;
  /**
   * `writeDocOpsNow` transactions from the oldest one that has not settled,
   * in issue order.
   * @typedef {{ resolve: () => void, reject: (error: Error) => void }} WriteResult
   * @typedef {{ ops: DocOp[], state: 'queued' | 'pending' | 'committed' | 'failed', results: WriteResult[] }} DocWrite
   * @type {DocWrite[]}
   */
  const docWrites = [];
  /** Timer of the next attempt of the failed writes, or `null`. */
  let retryTimer = null;
  /** @type {'idle' | 'waiting' | 'due' | 'reading' | 'ready' | 'paused'} */
  let retryState = 'idle';
  let delayRetry = false;
  /** @type {Error | null} */
  let quotaError = null;
  /** @param {MessageEvent} event */
  function handleChannelMessage(event) {
    const data = event?.data;
    if (!data || typeof data !== 'object') {
      return;
    }
    if (data.type === 'update' && data.update) {
      for (const listener of updateListeners) {
        listener(data.update, data.origin);
      }
    } else if (data.type === 'delete' && typeof data.docId === 'string') {
      for (const listener of deleteListeners) {
        listener(data.docId);
      }
    } else if (data.type === 'clocks' && Array.isArray(data.clocks)) {
      for (const [docId, ms] of data.clocks) {
        if (typeof docId === 'string' && Number.isFinite(ms)) {
          noteClock(docId, ms);
        }
      }
    } else if (data.type === 'changes') {
      /** @param {unknown} list */
      const ids = list =>
        Array.isArray(list) ? list.filter(id => typeof id === 'string') : [];
      /** @type {StorageChanges} */
      const changes = {
        docsUpdated: ids(data.docsUpdated),
        docsDeleted: ids(data.docsDeleted),
        blobsUpdated: ids(data.blobsUpdated),
        blobsDeleted: ids(data.blobsDeleted),
        watermarksUpdated: data.watermarksUpdated === true,
        ...(options.desktopReplica
          ? { markersUpdated: ids(data.markersUpdated) }
          : {}),
      };
      const blobsPrefetched = ids(data.blobsPrefetched);
      if (blobsPrefetched.length) {
        changes.blobsPrefetched = blobsPrefetched;
      }
      for (const listener of changeListeners) {
        try {
          listener(changes);
        } catch (error) {
          console.error('A storage change listener failed', error);
        }
      }
    }
  }

  /**
   * Tells the other connections of the database which documents, blobs, and
   * watermarks a committed transaction changed. The message holds IDs only,
   * never frames or blob bytes. Readers load the changed data on demand.
   *
   * @param {Partial<StorageChanges>} changes
   */
  function postChanges(changes) {
    /** @type {StorageChanges} */
    const message = {
      docsUpdated: [...new Set(changes.docsUpdated ?? [])],
      docsDeleted: [...new Set(changes.docsDeleted ?? [])],
      blobsUpdated: [...new Set(changes.blobsUpdated ?? [])],
      blobsDeleted: [...new Set(changes.blobsDeleted ?? [])],
      watermarksUpdated: changes.watermarksUpdated === true,
      ...(options.desktopReplica
        ? { markersUpdated: [...new Set(changes.markersUpdated ?? [])] }
        : {}),
    };
    const blobsPrefetched = [...new Set(changes.blobsPrefetched ?? [])];
    if (blobsPrefetched.length) {
      message.blobsPrefetched = blobsPrefetched;
    }
    if (
      !message.docsUpdated.length &&
      !message.docsDeleted.length &&
      !message.blobsUpdated.length &&
      !blobsPrefetched.length &&
      !message.blobsDeleted.length &&
      !message.watermarksUpdated &&
      !message.markersUpdated?.length
    ) {
      return;
    }
    try {
      channel?.postMessage({ type: 'changes', ...message });
    } catch {
      // Broadcast errors must not fail a committed transaction.
    }
  }

  /** @param {IDBVersionChangeEvent} event */
  function handleVersionChange(event) {
    if (event.newVersion !== IDB_SCHEMA_VERSION) {
      versionError = new Error(
        `Database version mismatch, expected ${IDB_SCHEMA_VERSION} but got ${event.newVersion}`
      );
      close();
    }
  }

  async function open() {
    if (versionError) {
      throw versionError;
    }
    closed = false;
    if (!db) {
      if (!openPromise) {
        const gen = openGen;
        const attempt = openWorkspaceIdb(options, {
          indexedDB: options.indexedDB,
        })
          .then(conn => {
            if (gen !== openGen || versionError) {
              conn.close();
              if (openPromise === attempt) {
                openPromise = null;
              }
              throw versionError || new Error('IndexedDB storage was closed');
            }
            db = conn;
            if (typeof db.addEventListener === 'function') {
              db.addEventListener('versionchange', handleVersionChange);
            }
            return db;
          })
          .catch(err => {
            if (openPromise === attempt) {
              openPromise = null;
            }
            throw err;
          });
        openPromise = attempt;
      }
      await openPromise;
    }
    if (!channel && typeof BroadcastChannelCtor === 'function') {
      channel = new BroadcastChannelCtor(channelName);
      channel.addEventListener('message', handleChannelMessage);
    }
    return /** @type {IDBDatabase} */ (db);
  }

  /**
   * Opens the workspace IndexedDB only if it already exists (`oldVersion > 0`),
   * returning `null` without creating an empty database when missing.
   *
   * @returns {Promise<IDBDatabase | null>}
   */
  async function openIfExists() {
    if (versionError) {
      throw versionError;
    }
    if (db) {
      return db;
    }
    if (openPromise) {
      return openPromise;
    }
    const gen = openGen;
    try {
      const conn = await openWorkspaceIdb(options, {
        indexedDB: options.indexedDB,
        createIfMissing: false,
      });
      if (gen !== openGen || versionError) {
        conn.close();
        throw versionError || new Error('IndexedDB storage was closed');
      }
      if (!db) {
        db = conn;
        if (typeof db.addEventListener === 'function') {
          db.addEventListener('versionchange', handleVersionChange);
        }
        if (!channel && typeof BroadcastChannelCtor === 'function') {
          channel = new BroadcastChannelCtor(channelName);
          channel.addEventListener('message', handleChannelMessage);
        }
      } else if (db !== conn) {
        conn.close();
      }
      return db;
    } catch (err) {
      if (err && typeof err === 'object' && err.code === 'IDB_NOT_FOUND') {
        return null;
      }
      throw err;
    }
  }

  function close() {
    closed = true;
    openGen += 1;
    if (retryTimer !== null) {
      clearTimer(retryTimer);
      retryTimer = null;
    }
    retryState = 'idle';
    delayRetry = false;
    quotaError = null;
    const error = versionError || new Error('IndexedDB storage was closed');
    for (const write of docWrites.splice(0)) {
      for (const { reject } of write.results) reject(error);
    }
    openPromise = null;
    if (channel) {
      channel.removeEventListener('message', handleChannelMessage);
      channel.close();
      channel = null;
    }
    if (db) {
      if (typeof db.removeEventListener === 'function') {
        db.removeEventListener('versionchange', handleVersionChange);
      }
      db.close();
      db = null;
    }
  }

  /**
   * Commits one or more CRDT updates atomically inside a single `readwrite`
   * IndexedDB transaction and broadcasts them after `tx.oncomplete`.
   *
   * @param {PendingDocWrite[]} batch
   * @returns {Promise<Array<{ docId: string, timestamp: Date }>>}
   */
  async function pushDocUpdatesBatch(batch) {
    if (readonlyMode) {
      throw new Error('Cannot write to readonly IDB storage');
    }
    if (!batch.length) {
      return [];
    }
    const conn = await open();
    const tx = conn.transaction(
      ['updates', 'clocks', 'peerClocks'],
      'readwrite'
    );
    const done = transactionDone(tx);
    const updatesStore = tx.objectStore('updates');
    const clocksStore = tx.objectStore('clocks');
    const peerClocksStore = tx.objectStore('peerClocks');

    /** @type {Array<{ update: PendingDocWrite, timestamp: Date }>} */
    const committed = [];

    try {
      for (const item of batch) {
        const prev = await requestToPromise(clocksStore.get(item.docId));
        const rawPrevMs = prev ? toDate(prev.timestamp, 0).getTime() : 0;
        const prevMs = Number.isFinite(rawPrevMs) ? rawPrevMs : 0;
        const rawNow = now();
        const safeNow = Number.isFinite(rawNow) ? rawNow : Date.now();
        const timestamp = new Date(Math.max(safeNow, prevMs + 1));

        /** @type {Record<string, unknown>} */
        const updateRecord = {
          docId: item.docId,
          bin: item.bin,
          createdAt: timestamp,
        };
        if (item.editor !== undefined) {
          updateRecord.editor = item.editor;
        }
        if (item.intent !== undefined) {
          updateRecord.intent = item.intent;
        }
        if (item.createForPeer !== undefined) {
          updateRecord.createForPeer = item.createForPeer;
        }

        await requestToPromise(updatesStore.add(updateRecord));
        await requestToPromise(
          clocksStore.put({ docId: item.docId, timestamp })
        );

        if (item.createForPeer) {
          const existing =
            (await requestToPromise(
              peerClocksStore.get([item.createForPeer, item.docId])
            )) || createPeerClock(item.createForPeer, item.docId);
          await requestToPromise(
            peerClocksStore.put({ ...existing, pendingCreate: true })
          );
          const root =
            (await requestToPromise(
              peerClocksStore.get([item.createForPeer, options.id])
            )) || createPeerClock(item.createForPeer, options.id);
          await requestToPromise(
            peerClocksStore.put({
              ...root,
              cacheToken: (root.cacheToken || 0) + 1,
            })
          );
        }

        committed.push({ update: item, timestamp });
      }
      for (const { update, timestamp } of committed) {
        noteClock(update.docId, timestamp.getTime());
      }
      if (typeof tx.commit === 'function') {
        tx.commit();
      }
      await done;
    } catch (error) {
      try {
        tx.abort();
      } catch {
        // Ignore if transaction already aborted or finished.
      }
      await done.catch(() => {});
      throw error;
    }

    for (const { update, timestamp } of committed) {
      const payload = {
        docId: update.docId,
        bin: update.bin,
        timestamp,
        editor: update.editor,
        createForPeer: update.createForPeer,
      };
      for (const listener of updateListeners) {
        try {
          listener(payload, update.origin);
        } catch {
          // Post-commit listener errors must not cause committed batches to be retried.
        }
      }
      if (channel) {
        try {
          channel.postMessage({
            type: 'update',
            update: payload,
            origin: update.origin,
          });
        } catch {
          // Broadcast errors must not cause committed batches to be retried.
        }
      }
    }

    postChanges({ docsUpdated: committed.map(({ update }) => update.docId) });
    return committed.map(({ update, timestamp }) => ({
      docId: update.docId,
      timestamp,
    }));
  }

  /**
   * Applies `ops` in order in one `readwrite` transaction over `updates`,
   * `snapshots`, and `clocks` (and `blobs` and `blobData` when `ops` put a
   * blob) that issues every request and commits within
   * this call, so the write completes even when the page unloads right after
   * it. A request issued from a request callback does not run once the page
   * unloads, and a transaction that waits for one holds back every later
   * transaction of the database, so the transaction reads nothing. A desktop
   * replica reads and writes pending markers in the same transaction.
   * The connection must be open (`open()` resolved).
   *
   * Each update gets the time after the newest time that this object knows
   * for its document: the times it read (`getDocRaw`, `getDocTimestamps`, the
   * reads before a write again), the times it wrote, and the times that
   * other connections post to the `BroadcastChannel` after their writes
   * commit. The clock of the document moves to that time, and the object
   * posts it. A delete keeps the known time, so an update after it still
   * sorts after the old updates. A delete removes the stored updates, snapshot, and clock of its
   * document. A blob op stores the blob record and its bytes, so a blob and
   * the document updates that refer to it commit or roll back together.
   *
   * When the transaction fails (for example, another connection wrote the
   * same time for a document first), the object waits until its later
   * `writeDocOpsNow` transactions settle, reads the newest stored time of
   * each document again, and writes the ops again. A committed delete
   * supersedes older failed ops for that document, and a later blob op
   * supersedes older failed ops for that blob. A failed delete retries
   * with the updates that committed after it. After a second failure in a
   * row the object waits `WRITE_RETRY_MS` before each new attempt. It
   * stops after `close()` or a version change. When the quota is exceeded,
   * it keeps the ops and the ops of each later call in call order, and
   * starts no transaction until a call with a delete or an explicit retry
   * (`retryPausedWrites`) writes all of them in one transaction.
   *
   * In the `complete` event of each transaction, before the returned promise
   * settles, the object calls `options.onDocOpsCommitted` with the op objects
   * that the transaction wrote (the objects of the call, or of an earlier
   * call when it writes them again).
   *
   * @param {DocOp[]} ops
   * @returns {Promise<void>} Resolves when each op or its replacement commits.
   * Rejects if storage runs out of space, at once while the
   * object keeps ops after a quota failure, or if the connection closes
   * before it can confirm the write.
   */
  function writeDocOpsNow(ops) {
    if (readonlyMode) {
      throw new Error('Cannot write to readonly IDB storage');
    }
    if (!db || closed) {
      throw new Error('IndexedDB storage is not open');
    }
    return new Promise((resolve, reject) => {
      const results = [{ resolve, reject }];
      if (retryState === 'paused') {
        // A deletion frees space, so it goes through while writes wait.
        if (ops.length && !ops.some(op => 'delete' in op || 'removed' in op)) {
          docWrites.push({ ops, state: 'failed', results: [] });
          if (ops.some(op => 'blobKey' in op)) dropStaleBlobs();
          reject(quotaError);
          return;
        }
        docWrites.push({ ops, state: 'queued', results });
        if (ops.some(op => 'blobKey' in op)) dropStaleBlobs();
        settleDocWrites();
      } else {
        issueDocWrite(ops, results);
      }
    });
  }

  /** Starts a paused replay even if the caller has no new ops. */
  function retryPausedWrites() {
    return retryState === 'paused' ? writeDocOpsNow([]) : null;
  }

  /**
   * @param {DocOp[]} ops
   * @param {WriteResult[]} results
   */
  function issueDocWrite(ops, results) {
    const gen = openGen;
    /** @type {DocWrite} */
    const write = { ops, state: 'pending', results };
    docWrites.push(write);
    if (ops.some(op => 'blobKey' in op)) dropStaleBlobs();
    /** @type {Map<string, number>} */
    const written = new Map();
    const markers = options.desktopReplica ? pendingMarkerOps(ops) : new Map();
    /** @type {Promise<void>} */
    let committed;
    /** @type {DocOp[]} */
    const applied = [];
    const superseded = [];
    let callbackError;
    try {
      const tx = beginDocWrite(
        ops,
        written,
        markers,
        applied,
        superseded,
        error => {
          callbackError ??= error;
        }
      );
      committed = new Promise((resolve, reject) => {
        // Report the ops in the `complete` event itself, before any read
        // transaction that started after this one can complete.
        tx.oncomplete = () => {
          if (callbackError) {
            reject(callbackError);
            return;
          }
          try {
            if (gen === openGen)
              options.onDocOpsCommitted?.(applied, superseded);
          } catch (error) {
            console.error('A commit listener failed', error);
          }
          resolve();
        };
        let requestError;
        tx.onerror = event => {
          const error = event.target?.error;
          if (error?.name !== 'AbortError') requestError ??= error;
        };
        tx.onabort = () =>
          reject(
            callbackError ||
              requestError ||
              tx.error ||
              new Error('IndexedDB transaction aborted')
          );
      });
    } catch (error) {
      committed = Promise.reject(error);
    }
    committed.then(
      () => {
        if (gen !== openGen) return;
        write.state = 'committed';
        supersedeDocWrites(write);
        if (written.size) {
          try {
            channel?.postMessage({ type: 'clocks', clocks: [...written] });
          } catch {
            // Broadcast errors must not cause committed writes to be retried.
          }
        }
        postChanges({
          docsUpdated: applied.flatMap(op => ('bin' in op ? [op.docId] : [])),
          ...(options.desktopReplica
            ? {
                markersUpdated: applied.flatMap(op =>
                  'acknowledgedWrites' in op ? [op.docId] : []
                ),
              }
            : {}),
          docsDeleted: applied.flatMap(op =>
            'delete' in op ? [op.docId] : []
          ),
          blobsUpdated: ops.flatMap(op =>
            'data' in op && 'blobKey' in op ? [op.blobKey] : []
          ),
          blobsDeleted: ops.flatMap(op =>
            'removed' in op ? [op.blobKey] : []
          ),
        });
        for (const { resolve } of results) resolve();
        settleDocWrites();
      },
      error => {
        if (gen !== openGen) return;
        write.state = 'failed';
        if (error?.name === 'QuotaExceededError') {
          if (retryTimer !== null) {
            clearTimer(retryTimer);
            retryTimer = null;
          }
          retryState = 'paused';
          if (quotaError === null) {
            console.warn(
              'IndexedDB could not save the changes because storage is full',
              error
            );
          }
          quotaError = error;
          for (const failed of docWrites) {
            if (failed.state !== 'failed') continue;
            for (const { reject } of failed.results.splice(0)) reject(error);
          }
        } else {
          console.error('IndexedDB write failed and is written again', error);
          if (retryState === 'paused') {
            for (const { reject } of write.results.splice(0)) reject(error);
          }
        }
        if (ops.some(op => 'blobKey' in op)) dropStaleBlobs();
        options.onDocWriteFailure?.(error, ops);
        settleDocWrites();
      }
    );
  }

  /**
   * Removes from each failed write the blob ops that a later write puts
   * again. Release the old bytes at once and wait for the replacements to
   * commit before confirming the write.
   */
  function dropStaleBlobs() {
    /** @type {Map<string, DocWrite>} */
    const later = new Map();
    for (let i = docWrites.length - 1; i >= 0; i -= 1) {
      const write = docWrites[i];
      if (write.state === 'failed' && later.size) {
        /** @type {Set<DocWrite>} */
        const owners = new Set();
        const ops = write.ops.filter(op => {
          const owner = 'blobKey' in op ? later.get(op.blobKey) : undefined;
          if (!owner) return true;
          if (owner.state !== 'committed') owners.add(owner);
          return false;
        });
        if (ops.length < write.ops.length) {
          write.ops = ops;
          // A partial replacement still needs the ops that remain here.
          if (ops.length) owners.add(write);
          else write.state = 'committed';
          followBlobReplacements(write.results.splice(0), owners);
        }
      }
      for (const op of write.ops) {
        if ('blobKey' in op && !later.has(op.blobKey)) {
          later.set(op.blobKey, write);
        }
      }
    }
  }

  /**
   * @param {WriteResult[]} results
   * @param {Set<DocWrite>} owners
   */
  function followBlobReplacements(results, owners) {
    if (!results.length) return;
    if (!owners.size) {
      for (const { resolve } of results) resolve();
      return;
    }
    if (retryState === 'paused' && quotaError) {
      for (const owner of owners) {
        if (owner.state !== 'failed') continue;
        for (const { reject } of results) reject(quotaError);
        return;
      }
    }
    if (owners.size === 1) {
      for (const owner of owners) owner.results.push(...results);
      return;
    }
    let remaining = owners.size;
    const result = {
      resolve() {
        if (remaining <= 0) return;
        remaining -= 1;
        if (remaining === 0) {
          for (const { resolve } of results) resolve();
        }
      },
      /** @param {Error} error */
      reject(error) {
        if (remaining <= 0) return;
        remaining = 0;
        for (const { reject } of results) reject(error);
      },
    };
    for (const owner of owners) owner.results.push(result);
  }

  /** @param {DocWrite} committed */
  function supersedeDocWrites(committed) {
    if (options.desktopReplica) return;
    const index = docWrites.indexOf(committed);
    if (index <= 0) return;
    const deleted = new Set(
      committed.ops.filter(op => 'delete' in op).map(op => op.docId)
    );
    if (!deleted.size) return;
    for (let i = 0; i < index; i += 1) {
      const write = docWrites[i];
      if (write.state !== 'failed') continue;
      write.ops = write.ops.filter(
        op => 'blobKey' in op || 'blobReceipt' in op || !deleted.has(op.docId)
      );
      if (!write.ops.length) {
        write.state = 'committed';
        for (const { resolve } of write.results) resolve();
      }
    }
  }

  /**
   * @param {DocOp[]} ops
   * @param {Map<string, number>} written The time of each written document.
   * @param {Map<string, PendingMarkerOp[]>} markers The marker changes of `ops`.
   * @param {DocOp[]} applied The operations that this transaction applies.
   * @param {(error: unknown) => void} onError
   * @returns {IDBTransaction}
   */
  function beginDocWrite(ops, written, markers, applied, superseded, onError) {
    if (!db) {
      throw new Error('IndexedDB storage is not open');
    }
    const stores = ['updates', 'snapshots', 'clocks'];
    if (ops.some(op => 'blobKey' in op)) stores.push('blobs', 'blobData');
    if (ops.some(op => 'blobPeer' in op)) stores.push('blobSync');
    if (options.desktopReplica) stores.push('peerClocks');
    const tx = db.transaction(stores, 'readwrite');
    const abortWith = error => {
      onError(error);
      try {
        tx.abort();
      } catch {
        // A request may have already aborted the transaction.
      }
    };
    const updatesStore = tx.objectStore('updates');
    const snapshotsStore = tx.objectStore('snapshots');
    const clocksStore = tx.objectStore('clocks');
    /** @type {Array<{ peer: string, key: string }>} */
    const pendingBlobs = [];
    /** @param {PendingMarkers} pendingMarkers */
    const apply = (
      pendingMarkers,
      state = {},
      receipts = new Map(),
      bodies = new Set()
    ) => {
      const peers = options.desktopReplica
        ? tx.objectStore('peerClocks')
        : null;
      let waiting = 0;
      const finishedRead = () => {
        waiting -= 1;
        if (!waiting) tx.commit?.();
      };
      const mark = id => {
        if (!pendingMarkers.has(id))
          pendingMarkers.set(id, { writes: new Map(), deletes: new Map() });
        return pendingMarkers.get(id);
      };
      const writeMarker = id => {
        const { writes, deletes, docEpoch, catalogEpoch, tombstone } = mark(id);
        if (
          writes.size ||
          deletes.size ||
          docEpoch ||
          catalogEpoch ||
          tombstone
        ) {
          peers.put({
            ...createPeerClock(WEB_DESKTOP_PENDING_PEER, id),
            writes: [...writes],
            deletes: [...deletes],
            docEpoch,
            catalogEpoch,
            tombstone,
          });
        } else {
          peers.delete([WEB_DESKTOP_PENDING_PEER, id]);
        }
      };
      const touched = new Set();
      const globalEpoch = () => state.catalogEpoch ?? 0;
      for (const op of ops) {
        if ('invalidateCatalog' in op) {
          if (op.invalidateAll) {
            state.catalogEpoch = globalEpoch() + 1;
            receipts.clear();
            waiting += 1;
            const request = peers
              .index('peer')
              .openKeyCursor(WEB_DESKTOP_CATALOG_PEER);
            request.onsuccess = () => {
              try {
                const cursor = request.result;
                if (!cursor) {
                  finishedRead();
                  return;
                }
                peers.delete(cursor.primaryKey);
                cursor.continue();
              } catch (error) {
                abortWith(error);
              }
            };
          }
          for (const id of op.invalidateCatalog) {
            const marker = mark(id);
            marker.catalogEpoch = (marker.catalogEpoch ?? 0) + 1;
            touched.add(id);
            receipts.delete(id);
            peers.delete([WEB_DESKTOP_CATALOG_PEER, id]);
          }
          op.nextCatalogEpoch = globalEpoch();
          op.nextDocCatalogEpochs = op.invalidateCatalog.map(id => [
            id,
            mark(id).catalogEpoch,
          ]);
          applied.push(op);
          continue;
        }
        if (peers && 'docId' in op) {
          const pending = mark(op.docId);
          const epoch = pending.docEpoch ?? 0;
          if ('catalogAt' in op) {
            if (
              op.cancelled ||
              pending.tombstone ||
              pending.deletes.size ||
              pending.writes.size ||
              (op.docEpoch ?? 0) !== epoch ||
              (op.catalogEpoch ?? 0) !== globalEpoch() ||
              (op.docCatalogEpoch ?? 0) !== (pending.catalogEpoch ?? 0) ||
              (!op.bin?.byteLength && !bodies.has(op.docId))
            ) {
              superseded.push(op);
              continue;
            }
            const clock = Math.max(op.catalogAt, receipts.get(op.docId) ?? 0);
            receipts.set(op.docId, clock);
            peers.put({
              ...createPeerClock(WEB_DESKTOP_CATALOG_PEER, op.docId),
              pulledRemoteClock: new Date(clock),
            });
            applied.push(op);
            if (!op.bin?.byteLength) continue;
          } else {
            if ('bin' in op) {
              if (
                (op.docEpoch ?? 0) !== epoch ||
                (pending.tombstone && !op.recreate)
              ) {
                op.supersededByDelete = !!pending.tombstone;
                superseded.push(op);
                continue;
              }
              if (op.recreate && pending.tombstone) {
                pending.tombstone = false;
                pending.docEpoch = epoch + 1;
                op.nextDocEpoch = pending.docEpoch;
                pending.deletes.clear();
                touched.add(op.docId);
              }
            } else if ('delete' in op) {
              if ((op.docEpoch ?? 0) !== epoch && !pending.tombstone) {
                superseded.push(op);
                continue;
              }
              pending.tombstone = true;
              touched.add(op.docId);
              bodies.delete(op.docId);
              receipts.delete(op.docId);
            }
            if (markers.has(op.docId)) {
              applyPendingMarkerOps(pendingMarkers, pendingMarkerOps([op]));
              touched.add(op.docId);
            }
            applied.push(op);
          }
          if (op.bin?.byteLength) bodies.add(op.docId);
        } else {
          applied.push(op);
        }
        if ('acknowledgedWrites' in op) continue;
        if ('blobReceipt' in op) {
          tx.objectStore('blobSync').put({
            peer: op.blobPeer,
            key: op.blobReceipt,
            uploadedAt: new Date(op.uploadedAt),
          });
          continue;
        }
        if ('blobKey' in op && 'removed' in op) {
          const deletedAt = new Date(now());
          tx.objectStore('blobs').put({
            key: op.blobKey,
            mime: '',
            size: 0,
            createdAt: deletedAt,
            deletedAt,
          });
          tx.objectStore('blobData').delete(op.blobKey);
          continue;
        }
        if ('blobKey' in op) {
          const ts = new Date(now());
          tx.objectStore('blobs').put({
            key: op.blobKey,
            mime: op.mime ?? 'application/octet-stream',
            size: op.data.byteLength,
            createdAt: ts,
            deletedAt: null,
          });
          tx.objectStore('blobData').put({ key: op.blobKey, data: op.data });
          if (op.blobPeer) {
            if (op.blobSync === 'uploaded') {
              tx.objectStore('blobSync').put({
                peer: op.blobPeer,
                key: op.blobKey,
                uploadedAt: ts,
              });
            } else {
              pendingBlobs.push({ peer: op.blobPeer, key: op.blobKey });
            }
          }
          continue;
        }
        if ('delete' in op) {
          updatesStore.delete(docKeys(op.docId));
          snapshotsStore.delete(op.docId);
          clocksStore.delete(op.docId);
          peers?.delete([WEB_DESKTOP_CATALOG_PEER, op.docId]);
          written.delete(op.docId);
          continue;
        }
        const timestamp = new Date(
          Math.max(now(), (knownClockMs.get(op.docId) ?? 0) + 1)
        );
        noteClock(op.docId, timestamp.getTime());
        written.set(op.docId, timestamp.getTime());
        updatesStore.add({
          docId: op.docId,
          bin: op.bin,
          createdAt: timestamp,
        });
        clocksStore.put({ docId: op.docId, timestamp });
      }
      for (const id of touched) writeMarker(id);
      if (peers && applied.length) {
        state.revision = (state.revision ?? 0) + 1;
        peers.put({ ...createPeerClock(...WEB_DESKTOP_STATE_KEY), ...state });
      }
      if (pendingBlobs.length) {
        // Read after the receipt writes, including receipts in the same batch.
        const sync = tx.objectStore('blobSync');
        waiting += pendingBlobs.length;
        for (const marker of pendingBlobs) {
          const current = sync.get([marker.peer, marker.key]);
          current.onsuccess = () => {
            try {
              if (!current.result) sync.put({ ...marker, uploadedAt: null });
              finishedRead();
            } catch (error) {
              abortWith(error);
            }
          };
        }
      }
      if (!waiting) tx.commit?.();
    };
    const pending = new Map();
    if (!options.desktopReplica) {
      try {
        apply(pending);
      } catch (error) {
        abortWith(error);
        throw error;
      }
    } else {
      const ids = new Set();
      for (const op of ops) {
        if ('docId' in op) ids.add(op.docId);
        if ('invalidateCatalog' in op) {
          for (const id of op.invalidateCatalog) ids.add(id);
        }
      }
      const peers = tx.objectStore('peerClocks');
      const receipts = new Map();
      const bodies = new Set();
      let state;
      let waiting = 0;
      const read = (request, use) => {
        waiting += 1;
        request.onsuccess = () => {
          try {
            use(request.result);
            if (--waiting === 0) apply(pending, state, receipts, bodies);
          } catch (error) {
            abortWith(error);
          }
        };
      };
      read(peers.get(WEB_DESKTOP_STATE_KEY), result => {
        state = result ?? {};
      });
      for (const id of ids) {
        read(clocksStore.get(id), record => {
          const ms = toDate(record?.timestamp).getTime();
          if (Number.isFinite(ms)) noteClock(id, ms);
        });
        read(peers.get([WEB_DESKTOP_PENDING_PEER, id]), record => {
          if (!record) return;
          pending.set(id, {
            ...record,
            writes: new Map(record.writes ?? []),
            deletes: new Map(record.deletes ?? []),
            tombstone: record.tombstone || !!record.deletes?.length,
          });
        });
      }
      for (const op of ops) {
        if (!('catalogAt' in op)) continue;
        const id = op.docId;
        read(peers.get([WEB_DESKTOP_CATALOG_PEER, id]), record => {
          if (record)
            receipts.set(id, toDate(record.pulledRemoteClock).getTime());
        });
        if (!op.bin?.byteLength) {
          read(snapshotsStore.get(id), row => {
            if (row?.bin?.byteLength) bodies.add(id);
          });
          read(updatesStore.index('docId').getAll(id), rows => {
            if (rows.some(row => row.bin?.byteLength)) bodies.add(id);
          });
        }
      }
    }
    return tx;
  }

  /**
   * Notes the newest stored time of each of `docIds`: its clock, its snapshot
   * time, and its newest update key. The read transaction commits within this
   * call, so it never waits for the page.
   *
   * @param {Iterable<string>} docIds
   * @returns {Promise<void>}
   */
  async function readStoredTimes(docIds) {
    if (!db) {
      throw new Error('IndexedDB storage is not open');
    }
    const tx = db.transaction(['updates', 'snapshots', 'clocks'], 'readonly');
    const done = transactionDone(tx);
    /** @param {string} docId @param {unknown} value */
    const note = (docId, value) => {
      if (value !== undefined && value !== null) {
        const ms = toDate(/** @type {Date | number} */ (value)).getTime();
        if (Number.isFinite(ms)) noteClock(docId, ms);
      }
    };
    for (const docId of docIds) {
      const clock = tx.objectStore('clocks').get(docId);
      clock.onsuccess = () => note(docId, clock.result?.timestamp);
      const snapshot = tx.objectStore('snapshots').get(docId);
      snapshot.onsuccess = () => note(docId, snapshot.result?.updatedAt);
      const newest = tx
        .objectStore('updates')
        .openKeyCursor(docKeys(docId), 'prev');
      newest.onsuccess = () => {
        const key = newest.result?.primaryKey;
        note(docId, Array.isArray(key) ? key[1] : undefined);
      };
    }
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    return done;
  }

  function settleDocWrites() {
    if (closed || versionError) {
      return;
    }
    while (docWrites[0]?.state === 'committed') {
      docWrites.shift();
      if (retryState === 'idle') delayRetry = false;
    }
    if (retryState === 'reading') return;
    if (!docWrites.length) {
      if (retryTimer !== null) {
        clearTimer(retryTimer);
        retryTimer = null;
      }
      retryState = 'idle';
      delayRetry = false;
      quotaError = null;
      return;
    }
    if (
      retryState === 'waiting' ||
      docWrites.some(write => write.state === 'pending')
    ) {
      return;
    }
    if (retryState === 'paused') {
      if (docWrites.some(write => write.state === 'queued')) {
        retryState = 'idle';
        delayRetry = false;
        rewrite();
      }
      return;
    }
    if (retryState === 'ready') {
      retryState = 'idle';
      delayRetry = true;
      rewrite();
      return;
    }
    const gen = openGen;
    if (retryState === 'idle' && delayRetry) {
      retryState = 'waiting';
      retryTimer = setTimer(() => {
        if (gen !== openGen || retryState !== 'waiting') return;
        retryTimer = null;
        retryState = 'due';
        settleDocWrites();
      }, WRITE_RETRY_MS);
      return;
    }
    retryState = 'reading';
    const newest = docWrites.at(-1);
    const docIds = new Set(
      docWrites
        .filter(write => write.state === 'failed')
        .flatMap(write =>
          write.ops.flatMap(op => ('docId' in op ? [op.docId] : []))
        )
    );
    void readStoredTimes(docIds).then(
      () => {
        if (gen !== openGen || retryState !== 'reading') return;
        // A write that arrived during the read can fail with a stale clock.
        retryState = docWrites.at(-1) === newest ? 'ready' : 'due';
        settleDocWrites();
      },
      () => {
        if (gen !== openGen || retryState !== 'reading') return;
        retryState = 'idle';
        delayRetry = true;
        settleDocWrites();
      }
    );
  }

  /**
   * Writes the failed ops again, with the updates after each failed delete
   * and only the newest op of each blob.
   */
  function rewrite() {
    /** @type {Map<string, number>} */
    const lastQueuedDelete = new Map();
    for (const [index, write] of docWrites.entries()) {
      if (write.state !== 'queued') continue;
      for (const op of write.ops) {
        if ('delete' in op) lastQueuedDelete.set(op.docId, index);
      }
    }
    const deleted = new Set();
    const ops = [];
    const results = [];
    for (const [index, write] of docWrites.splice(0).entries()) {
      if (write.state !== 'committed') {
        results.push(...write.results);
        for (const op of write.ops) {
          if (
            write.state === 'failed' &&
            'docId' in op &&
            index < (lastQueuedDelete.get(op.docId) ?? -1)
          ) {
            continue;
          }
          if ('delete' in op) deleted.add(op.docId);
          ops.push(op);
        }
      } else {
        ops.push(
          ...write.ops.filter(op => 'bin' in op && deleted.has(op.docId))
        );
      }
    }
    /** @type {Map<string, number>} */
    const newest = new Map();
    ops.forEach((op, index) => {
      if ('blobKey' in op) newest.set(op.blobKey, index);
    });
    issueDocWrite(
      ops.filter(
        (op, index) => !('blobKey' in op) || newest.get(op.blobKey) === index
      ),
      results
    );
  }

  /**
   * @param {PendingDocWrite} update
   * @param {string} [origin]
   */
  async function pushDocUpdate(update, origin) {
    const [res] = await pushDocUpdatesBatch([
      { ...update, origin: origin ?? update.origin },
    ]);
    return res;
  }

  /**
   * Atomically initializes a document only if both `snapshots` and `updates`
   * have zero non-empty frames for `update.docId` at commit time.
   * Serializes across same-origin tabs via a single `readwrite` IndexedDB
   * transaction over `['snapshots', 'updates', 'clocks']`, returning
   * `{ created: false, raw }` with the winner's persisted frames when another
   * tab initialized the document first.
   *
   * @param {{ docId: string, bin: Uint8Array, origin?: string }} update
   * @param {string} [origin]
   * @returns {Promise<{ created: boolean, raw: { docId: string, snapshot: Uint8Array | null, updates: Uint8Array[], timestamp: Date } | null, timestamp: Date }>}
   */
  async function createDocIfMissing(update, origin) {
    if (readonlyMode) {
      throw new Error('Cannot write to readonly IDB storage');
    }
    const conn = await open();
    const tx = conn.transaction(
      ['snapshots', 'updates', 'clocks'],
      'readwrite'
    );
    const done = transactionDone(tx);
    const snapshotsStore = tx.objectStore('snapshots');
    const updatesStore = tx.objectStore('updates');
    const clocksStore = tx.objectStore('clocks');

    /** @type {{ created: boolean, raw: { docId: string, snapshot: Uint8Array | null, updates: Uint8Array[], timestamp: Date } | null, timestamp: Date } | null} */
    let outcome = null;
    const effectiveOrigin = origin ?? update.origin;

    try {
      const [snapshot, existingUpdates] = await Promise.all([
        requestToPromise(snapshotsStore.get(update.docId)),
        requestToPromise(updatesStore.index('docId').getAll(update.docId)),
      ]);
      const hasExistingSnapshot = Boolean(
        snapshot?.bin && snapshot.bin.byteLength > 0
      );
      const nonEmptyUpdates = existingUpdates.filter(
        entry => entry?.bin && entry.bin.byteLength > 0
      );

      if (hasExistingSnapshot || nonEmptyUpdates.length > 0) {
        nonEmptyUpdates.sort(
          (a, b) =>
            toDate(a.createdAt).getTime() - toDate(b.createdAt).getTime()
        );
        const existingTs = new Date(
          Math.max(
            hasExistingSnapshot ? toDate(snapshot.updatedAt).getTime() : 0,
            nonEmptyUpdates.length
              ? toDate(
                  nonEmptyUpdates[nonEmptyUpdates.length - 1].createdAt
                ).getTime()
              : 0
          )
        );
        outcome = {
          created: false,
          raw: {
            docId: update.docId,
            snapshot: hasExistingSnapshot ? snapshot.bin : null,
            updates: nonEmptyUpdates.map(entry => entry.bin),
            timestamp: existingTs,
          },
          timestamp: existingTs,
        };
      } else {
        const prev = await requestToPromise(clocksStore.get(update.docId));
        const rawPrevMs = prev ? toDate(prev.timestamp, 0).getTime() : 0;
        const prevMs = Number.isFinite(rawPrevMs) ? rawPrevMs : 0;
        const rawNow = now();
        const safeNow = Number.isFinite(rawNow) ? rawNow : Date.now();
        const timestamp = new Date(Math.max(safeNow, prevMs + 1));

        await requestToPromise(
          updatesStore.add({
            docId: update.docId,
            bin: update.bin,
            createdAt: timestamp,
          })
        );
        await requestToPromise(
          clocksStore.put({ docId: update.docId, timestamp })
        );
        outcome = { created: true, raw: null, timestamp };
      }

      if (typeof tx.commit === 'function') {
        tx.commit();
      }
      await done;
    } catch (error) {
      try {
        tx.abort();
      } catch {
        // Ignore if transaction already aborted or finished.
      }
      await done.catch(() => {});
      throw error;
    }

    if (outcome.created) {
      const payload = {
        docId: update.docId,
        bin: update.bin,
        timestamp: outcome.timestamp,
      };
      for (const listener of updateListeners) {
        try {
          listener(payload, effectiveOrigin);
        } catch {
          // Post-commit listener errors must not fail committed initialization.
        }
      }
      if (channel) {
        try {
          channel.postMessage({
            type: 'update',
            update: payload,
            origin: effectiveOrigin,
          });
        } catch {
          // Broadcast errors must not fail committed initialization.
        }
      }
      postChanges({ docsUpdated: [update.docId] });
    }
    return outcome;
  }

  /**
   * Reads raw unmerged snapshot + ordered update frames for a document so a
   * native CRDT engine (for example Rust `y-octo`) can apply them in order
   * without requiring a JS `mergeUpdates` callback.
   *
   * `snapshotUpdatedAt` and `updateTimes` (the `createdAt` of each update,
   * in the order of `updates`) identify the frames for
   * `compactDocWithMerged`.
   *
   * @param {string} docId
   * @returns {Promise<RawDoc | null>}
   */
  async function getDocRaw(docId) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const readTx = conn.transaction(['snapshots', 'updates'], 'readonly');
    const readDone = transactionDone(readTx);
    const [snapshot, updates] = await Promise.all([
      requestToPromise(readTx.objectStore('snapshots').get(docId)),
      requestToPromise(
        readTx.objectStore('updates').index('docId').getAll(docId)
      ),
    ]);
    await readDone;

    if (!snapshot && !updates.length) {
      return null;
    }

    updates.sort(
      (a, b) => toDate(a.createdAt).getTime() - toDate(b.createdAt).getTime()
    );
    const timestamp = new Date(
      Math.max(
        snapshot ? toDate(snapshot.updatedAt).getTime() : 0,
        updates.length
          ? toDate(updates[updates.length - 1].createdAt).getTime()
          : 0
      )
    );
    noteClock(docId, timestamp.getTime());
    return {
      docId,
      snapshot: snapshot ? snapshot.bin : null,
      snapshotUpdatedAt: snapshot ? toDate(snapshot.updatedAt) : null,
      updates: updates.map(entry => entry.bin),
      updateTimes: updates.map(entry => entry.createdAt),
      timestamp,
    };
  }

  /**
   * Reads non-empty frames for documents with a positive timestamp.
   *
   * @returns {Promise<Map<string, Uint8Array[]>>}
   */
  async function getAllDocsRaw() {
    const conn = await openIfExists();
    if (!conn) return new Map();

    const tx = conn.transaction(['clocks', 'snapshots', 'updates'], 'readonly');
    const [clocks, snapshots, updates] = await Promise.all([
      requestToPromise(tx.objectStore('clocks').getAll()),
      requestToPromise(tx.objectStore('snapshots').getAll()),
      requestToPromise(tx.objectStore('updates').getAll()),
      transactionDone(tx),
    ]);
    return assembleDocFrames(clocks, snapshots, updates, noteClock);
  }

  /**
   * Collect the clocks and document IDs without cloning ordinary page frames.
   * The root, managed tables and pending markers share this read snapshot.
   */
  async function readDesktopReplica() {
    if (closed) throw new Error('IndexedDB storage was closed');
    const conn = await openIfExists();
    const pending = new Map();
    const deleted = new Map();
    const presentDocIds = new Set();
    const frames = new Map();
    const pulled = new Map();
    if (!conn) return { frames, pending, deleted, presentDocIds, pulled };

    const tx = conn.transaction(
      ['clocks', 'snapshots', 'updates', 'peerClocks'],
      'readonly'
    );
    const snapshots = tx.objectStore('snapshots');
    const updates = tx.objectStore('updates');
    const peers = tx.objectStore('peerClocks');
    const bootstrap = new Map();
    const bodies = new Set();
    const fences = new Map();
    const userPrefix = `userdata$${options.account?.userId}$`;
    const readBootstrap = id => {
      if (bootstrap.has(id)) return;
      const read = readDesktopFrames(tx, id, noteClock);
      void read.catch(() => {});
      bootstrap.set(id, read);
    };
    const add = id => {
      if (typeof id !== 'string') return;
      presentDocIds.add(id);
      if (
        id === options.id ||
        id.startsWith('db$') ||
        id.startsWith(userPrefix)
      ) {
        readBootstrap(id);
      }
    };

    readBootstrap(options.id);
    const clocks = tx.objectStore('clocks').getAll();
    clocks.onsuccess = () => {
      for (const { docId, timestamp } of clocks.result) {
        noteClock(docId, toDate(timestamp).getTime());
        add(docId);
      }
    };
    const keys = snapshots.getAllKeys();
    keys.onsuccess = () => {
      for (const key of keys.result) {
        add(key);
        bodies.add(key);
      }
    };
    const ids = updates.index('docId').openKeyCursor(null, 'nextunique');
    ids.onsuccess = () => {
      const cursor = ids.result;
      if (!cursor) return;
      add(cursor.key);
      bodies.add(cursor.key);
      cursor.continue();
    };
    const snapshotTimes = snapshots.index('updatedAt').openKeyCursor();
    snapshotTimes.onsuccess = () => {
      const cursor = snapshotTimes.result;
      if (!cursor) return;
      noteClock(String(cursor.primaryKey), toDate(cursor.key).getTime());
      cursor.continue();
    };
    scanUpdateTimes(updates, noteClock);
    const state = peers.get(WEB_DESKTOP_STATE_KEY);
    const markerRequest = peers.index('peer').getAll(WEB_DESKTOP_PENDING_PEER);
    const pulledRequest = peers.index('peer').getAll(WEB_DESKTOP_CATALOG_PEER);
    await transactionDone(tx);
    if (closed) throw new Error('IndexedDB storage was closed');

    for (const {
      docId,
      writes,
      deletes,
      docEpoch,
      catalogEpoch,
      tombstone,
    } of markerRequest.result) {
      if (docEpoch || catalogEpoch || tombstone || deletes?.length) {
        fences.set(docId, [
          docEpoch ?? 0,
          catalogEpoch ?? 0,
          tombstone || !!deletes?.length,
        ]);
      }
      if (tombstone || deletes?.length) {
        bodies.delete(docId);
        presentDocIds.delete(docId);
      }
      if (writes?.length) pending.set(docId, writes);
      if (deletes?.length) {
        deleted.set(docId, deletes);
        presentDocIds.delete(docId);
      }
    }
    for (const { docId, pulledRemoteClock } of pulledRequest.result) {
      const timestamp = toDate(pulledRemoteClock).getTime();
      if (timestamp > 0 && bodies.has(docId) && !pending.has(docId)) {
        pulled.set(docId, timestamp);
      }
    }
    for (const [id, read] of bootstrap) {
      const result = await read;
      if (result.frames.length && !deleted.has(id))
        frames.set(id, result.frames);
    }
    return {
      frames,
      pending,
      deleted,
      presentDocIds,
      pulled,
      fences,
      catalogEpoch: state.result?.catalogEpoch ?? 0,
    };
  }

  /** Read a batch of documents and the exact pending versions their frames cover. */
  async function readDesktopDocs(docIds) {
    if (closed) throw new Error('IndexedDB storage was closed');
    const conn = await openIfExists();
    if (!conn)
      return docIds.map(() => ({ frames: [], writes: [], deletes: [] }));
    const tx = conn.transaction(
      ['clocks', 'snapshots', 'updates', 'peerClocks'],
      'readonly'
    );
    const [docs] = await Promise.all([
      Promise.all(docIds.map(docId => readDesktopFrames(tx, docId, noteClock))),
      transactionDone(tx),
    ]);
    if (closed) throw new Error('IndexedDB storage was closed');
    return docs;
  }

  /** Read pending markers when another tab writes or this tab takes the lease. */
  async function desktopRevision() {
    const conn = await openIfExists();
    if (!conn || closed) throw new Error('IndexedDB storage was closed');
    const tx = conn.transaction('peerClocks', 'readonly');
    const [state] = await Promise.all([
      requestToPromise(tx.objectStore('peerClocks').get(WEB_DESKTOP_STATE_KEY)),
      transactionDone(tx),
    ]);
    return state?.revision ?? 0;
  }

  async function listDesktopPending(includeTombstones = false) {
    if (closed) throw new Error('IndexedDB storage was closed');
    const conn = await openIfExists();
    return conn ? readPendingMarkers(conn, includeTombstones) : new Map();
  }

  /**
   * Reads the frames of the documents in `docIds` and of the documents whose
   * ID starts with a prefix in `prefixes`, in one read-only transaction.
   * Read updates of each specified document in one batch. Startup reads
   * with prefixes use key cursors so each request reads one update value.
   * Each read document gets a known time, 0 when nothing is stored for it.
   *
   * With `prefixes`, the transaction also reads the newest stored time of
   * every document without frames: the `clocks` records (a document ID and
   * a time), the `updatedAt` index keys of `snapshots`, and the newest
   * `updates` key of each document. Then each later write of a document that
   * this read did not load still gets a time after its stored times, as
   * after `getAllDocsRaw`.
   *
   * @param {Iterable<string>} docIds
   * @param {readonly string[]} [prefixes]
   * @returns {Promise<Map<string, Uint8Array[]>>}
   */
  async function readDocFramesByKey(docIds, prefixes = []) {
    const conn = await openIfExists();
    if (!conn) return new Map();
    const tx = conn.transaction(['clocks', 'snapshots', 'updates'], 'readonly');
    const done = transactionDone(tx);
    const clocksStore = tx.objectStore('clocks');
    const snapshotsStore = tx.objectStore('snapshots');
    const updatesStore = tx.objectStore('updates');
    const KeyRange = globalThis.IDBKeyRange;
    /** @type {Map<string, any>} */
    const clocks = new Map();
    /** @type {Map<string, any>} */
    const snapshots = new Map();
    /** @type {Map<string, any[]>} */
    const updates = new Map();
    /** @type {Set<string>} */
    const seen = new Set();
    const readAllClocks = prefixes.length > 0;
    if (readAllClocks) {
      const all = clocksStore.getAll();
      all.onsuccess = () => {
        for (const clock of all.result) clocks.set(clock.docId, clock);
      };
      // A connection with a slow clock can put a clock below a stored
      // update or snapshot time. Key cursors read those times too, without
      // frames: the `updatedAt` index of `snapshots`, and the newest
      // `[docId, createdAt]` key of each document in `updates`.
      const snapshotTimes = snapshotsStore.index('updatedAt').openKeyCursor();
      snapshotTimes.onsuccess = () => {
        const current = snapshotTimes.result;
        if (!current) return;
        const ms = toDate(/** @type {Date} */ (current.key)).getTime();
        noteClock(String(current.primaryKey), ms);
        current.continue();
      };
      scanUpdateTimes(updatesStore, noteClock);
    }

    /** @param {string} docId */
    const readDoc = docId => {
      if (seen.has(docId)) return;
      seen.add(docId);
      if (!readAllClocks) {
        const clock = clocksStore.get(docId);
        clock.onsuccess = () => {
          if (clock.result) clocks.set(docId, clock.result);
        };
      }
      const snapshot = snapshotsStore.get(docId);
      snapshot.onsuccess = () => {
        if (snapshot.result) snapshots.set(docId, snapshot.result);
      };
    };
    /**
     * Reads each update in `range` in key order, and the clock and snapshot
     * of its document.
     *
     * @param {IDBKeyRange} range
     */
    const readUpdates = range => {
      const cursor = updatesStore.openKeyCursor(range);
      cursor.onsuccess = () => {
        const current = cursor.result;
        if (!current) return;
        const key = /** @type {[string, Date | number]} */ (current.primaryKey);
        readDoc(key[0]);
        const list = updates.get(key[0]) ?? [];
        updates.set(key[0], list);
        const index = list.push(null) - 1;
        const update = updatesStore.get(key);
        update.onsuccess = () => {
          list[index] = update.result;
        };
        current.continue();
      };
    };

    for (const docId of new Set(docIds)) {
      if (!docId) continue;
      // A prefix range below reads a document with that prefix.
      if (prefixes.some(prefix => docId.startsWith(prefix))) continue;
      readDoc(docId);
      if (readAllClocks) {
        readUpdates(docKeys(docId));
        continue;
      }
      const batch = updatesStore.getAll(docKeys(docId));
      batch.onsuccess = () => {
        const [first] = batch.result;
        if (first) updates.set(first.docId, batch.result);
      };
    }
    for (const prefix of prefixes) {
      const upper = `${prefix}\uffff`;
      const snapshotKeys = snapshotsStore.openKeyCursor(
        KeyRange.bound(prefix, upper)
      );
      snapshotKeys.onsuccess = () => {
        const current = snapshotKeys.result;
        if (!current) return;
        readDoc(String(current.primaryKey));
        current.continue();
      };
      // `[prefix]` sorts below every `[docId, createdAt]` key whose `docId`
      // starts with `prefix`, and `[upper]` sorts above them.
      readUpdates(KeyRange.bound([prefix], [upper]));
    }
    await done;
    const docs = assembleDocFrames(
      [...clocks.values()],
      [...snapshots.values()],
      [...updates.values()].flat().filter(Boolean),
      noteClock
    );
    for (const docId of seen) {
      if (!knownClockMs.has(docId)) knownClockMs.set(docId, 0);
    }
    return docs;
  }

  /**
   * Reads the frames that the first screen of the space needs, without the
   * frames of other pages and without blob bytes: the workspace root
   * document, every workspace table (`db$*`), every user table
   * (`userdata$*`), the editor settings of a userspace, and the documents in
   * `includeDocIds` (for example the documents of the open tabs). It also
   * reads the `clocks` records of all documents (see `readDocFramesByKey`).
   *
   * @param {{ includeDocIds?: Iterable<string> }} [opts]
   * @returns {Promise<Map<string, Uint8Array[]>>}
   */
  function getTier1DocsRaw({ includeDocIds = [] } = {}) {
    const docIds = [options.id];
    if (options.type === 'userspace') docIds.push(EDITOR_SETTING_DOC_ID);
    return readDocFramesByKey(
      [...docIds, ...includeDocIds],
      TABLE_DOC_PREFIXES
    );
  }

  /**
   * Reads the frames of the documents in `docIds` in one read-only
   * transaction. A document without stored frames is not in the result.
   *
   * @param {Iterable<string>} docIds
   * @returns {Promise<Map<string, Uint8Array[]>>}
   */
  function getDocsByIdsRaw(docIds) {
    return readDocFramesByKey(docIds);
  }

  /**
   * Lists the ID of each document that has a stored snapshot or update. It
   * reads keys only, never frames.
   *
   * @returns {Promise<string[]>}
   */
  async function listDocIds() {
    const conn = await openIfExists();
    if (!conn) return [];
    const tx = conn.transaction(['snapshots', 'updates'], 'readonly');
    const done = transactionDone(tx);
    /** @type {Set<string>} */
    const ids = new Set();
    for (const name of ['snapshots', 'updates']) {
      const cursor = tx.objectStore(name).openKeyCursor();
      cursor.onsuccess = () => {
        const current = cursor.result;
        if (!current) return;
        const key = current.primaryKey;
        if (Array.isArray(key)) {
          ids.add(String(key[0]));
          // Skip the other updates of this document.
          current.continue([key[0], []]);
        } else {
          ids.add(String(key));
          current.continue();
        }
      };
    }
    await done;
    return [...ids];
  }

  /**
   * Reads a document snapshot + pending updates from same-origin IDB v3.
   * When multiple CRDT frames exist, requires a `mergeUpdates` callback (never
   * raw-concatenates Yjs/y-octo V1 frames). When `opts.compact` is true,
   * re-verifies snapshot and updates inside the `readwrite` transaction before
   * compacting so concurrent writes are never lost.
   *
   * @param {string} docId
   * @param {{ compact?: boolean, mergeUpdates?: (updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array> }} [opts]
   */
  async function getDoc(docId, opts = {}) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const readTx = conn.transaction(['snapshots', 'updates'], 'readonly');
    const readDone = transactionDone(readTx);
    const [snapshot, updates] = await Promise.all([
      requestToPromise(readTx.objectStore('snapshots').get(docId)),
      requestToPromise(
        readTx.objectStore('updates').index('docId').getAll(docId)
      ),
    ]);
    await readDone;

    if (!updates.length) {
      return snapshot
        ? {
            docId,
            bin: snapshot.bin,
            timestamp: toDate(snapshot.updatedAt),
          }
        : null;
    }

    updates.sort(
      (a, b) => toDate(a.createdAt).getTime() - toDate(b.createdAt).getTime()
    );
    const sources = [
      ...(snapshot ? [snapshot.bin] : []),
      ...updates.map(entry => entry.bin),
    ];
    const merger =
      typeof opts.mergeUpdates === 'function'
        ? opts.mergeUpdates
        : configuredMergeUpdates;
    if (sources.length > 1 && !merger) {
      throw new TypeError(
        'mergeUpdates callback is required to merge multiple CRDT updates; use getDocRaw() for raw frames'
      );
    }
    const mergedBin = sources.length === 1 ? sources[0] : await merger(sources);
    const timestamp = new Date(
      Math.max(
        snapshot ? toDate(snapshot.updatedAt).getTime() : 0,
        toDate(updates[updates.length - 1].createdAt).getTime()
      )
    );

    if (opts.compact && !readonlyMode) {
      const writeTx = conn.transaction(['snapshots', 'updates'], 'readwrite');
      const writeDone = transactionDone(writeTx);
      const snapshotsStore = writeTx.objectStore('snapshots');
      const updatesStore = writeTx.objectStore('updates');
      const [currentSnapshot, currentUpdates] = await Promise.all([
        requestToPromise(snapshotsStore.get(docId)),
        Promise.all(
          updates.map(entry =>
            requestToPromise(updatesStore.get([docId, entry.createdAt]))
          )
        ),
      ]);
      const snapshotUnchanged =
        (currentSnapshot
          ? toDate(currentSnapshot.updatedAt).getTime()
          : null) ===
          (snapshot ? toDate(snapshot.updatedAt).getTime() : null) &&
        bytesEqual(currentSnapshot?.bin, snapshot?.bin);
      const updatesUnchanged = updates.every((entry, idx) =>
        bytesEqual(currentUpdates[idx]?.bin, entry.bin)
      );
      if (snapshotUnchanged && updatesUnchanged) {
        await requestToPromise(
          snapshotsStore.put({
            docId,
            bin: mergedBin,
            createdAt: currentSnapshot
              ? toDate(currentSnapshot.createdAt)
              : timestamp,
            updatedAt: timestamp,
          })
        );
        for (const entry of updates) {
          await requestToPromise(updatesStore.delete([docId, entry.createdAt]));
        }
      }
      if (typeof writeTx.commit === 'function') {
        writeTx.commit();
      }
      await writeDone;
    }

    return { docId, bin: mergedBin, timestamp };
  }

  /**
   * Replaces the frames that `source` (a `getDocRaw` result) read with
   * `mergedBin`, a CRDT snapshot merged outside IndexedDB. One transaction
   * checks the snapshot and every source update before it writes the merged
   * snapshot, advances the clock, and deletes those exact update keys.
   *
   * @param {{ docId: string, mergedBin: Uint8Array, source: RawDoc | null }} params
   * @returns {Promise<{ compacted: boolean }>}
   */
  async function compactDocWithMerged({ docId, mergedBin, source }) {
    if (readonlyMode) {
      throw new Error('Cannot compact readonly IDB storage');
    }
    if (!source || (source.snapshot == null && !source.updates?.length)) {
      return { compacted: false };
    }
    const conn = await open();
    const tx = conn.transaction(
      ['snapshots', 'updates', 'clocks'],
      'readwrite'
    );
    const done = transactionDone(tx);
    const snapshotsStore = tx.objectStore('snapshots');
    const updatesStore = tx.objectStore('updates');
    const clocksStore = tx.objectStore('clocks');
    let compacted = false;
    try {
      const [currentSnapshot, currentUpdates, clock] = await Promise.all([
        requestToPromise(snapshotsStore.get(docId)),
        Promise.all(
          source.updateTimes.map(createdAt =>
            requestToPromise(updatesStore.get([docId, createdAt]))
          )
        ),
        requestToPromise(clocksStore.get(docId)),
      ]);
      const snapshotMs = currentSnapshot
        ? toDate(currentSnapshot.updatedAt).getTime()
        : null;
      const updatesUnchanged =
        currentUpdates.length === source.updates.length &&
        currentUpdates.every(
          (entry, i) => entry && bytesEqual(entry.bin, source.updates[i])
        );
      if (
        snapshotMs === (source.snapshotUpdatedAt?.getTime() ?? null) &&
        bytesEqual(currentSnapshot?.bin, source.snapshot ?? undefined) &&
        updatesUnchanged
      ) {
        let updatedAtMs = snapshotMs ?? 0;
        for (const createdAt of source.updateTimes) {
          updatedAtMs = Math.max(updatedAtMs, toDate(createdAt).getTime());
        }
        const updatedAt = new Date(updatedAtMs);
        await requestToPromise(
          snapshotsStore.put({
            docId,
            bin: mergedBin,
            createdAt: currentSnapshot
              ? toDate(currentSnapshot.createdAt)
              : updatedAt,
            updatedAt,
          })
        );
        if (!clock || toDate(clock.timestamp) < updatedAt) {
          await requestToPromise(
            clocksStore.put({ ...clock, docId, timestamp: updatedAt })
          );
        }
        for (const createdAt of source.updateTimes) {
          await requestToPromise(updatesStore.delete([docId, createdAt]));
        }
        compacted = true;
      }
      if (typeof tx.commit === 'function') {
        tx.commit();
      }
      await done;
    } catch (error) {
      try {
        tx.abort();
      } catch {
        // Ignore if already finished.
      }
      await done.catch(() => {});
      throw error;
    }
    if (compacted) postChanges({ docsUpdated: [docId] });
    return { compacted };
  }

  /**
   * @param {string} docId
   */
  async function deleteDoc(docId) {
    if (readonlyMode) {
      throw new Error('Cannot delete from readonly IDB storage');
    }
    const conn = await open();
    const tx = conn.transaction(
      ['snapshots', 'updates', 'clocks', 'peerClocks'],
      'readwrite'
    );
    const done = transactionDone(tx);
    const updates = await requestToPromise(
      tx.objectStore('updates').index('docId').getAll(docId)
    );
    for (const entry of updates) {
      await requestToPromise(
        tx.objectStore('updates').delete([entry.docId, entry.createdAt])
      );
    }
    await requestToPromise(tx.objectStore('snapshots').delete(docId));
    await requestToPromise(tx.objectStore('clocks').delete(docId));
    const peersStore = tx.objectStore('peerClocks');
    const allPeers = await requestToPromise(peersStore.getAll());
    for (const record of allPeers) {
      if (record.docId !== docId || !record.pendingCreate) {
        continue;
      }
      await requestToPromise(
        peersStore.put({ ...record, pendingCreate: false })
      );
      const root =
        (await requestToPromise(peersStore.get([record.peer, options.id]))) ||
        createPeerClock(record.peer, options.id);
      await requestToPromise(
        peersStore.put({ ...root, cacheToken: (root.cacheToken || 0) + 1 })
      );
    }
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    await done;

    for (const listener of deleteListeners) {
      listener(docId);
    }
    channel?.postMessage({ type: 'delete', docId });
    postChanges({ docsDeleted: [docId] });
  }

  /**
   * The time of each stored document that is later than `after`: the newest
   * of its clock, its snapshot time, and its update keys. A clock that a
   * concurrent write of another page put lower than a stored update does not
   * hide that update.
   *
   * @param {Date} [after]
   * @returns {Promise<Record<string, Date>>}
   */
  async function getDocTimestamps(after = new Date(0)) {
    const conn = await openIfExists();
    if (!conn) {
      return {};
    }
    const tx = conn.transaction(['clocks', 'snapshots', 'updates'], 'readonly');
    const done = transactionDone(tx);
    const [clocks, snapshots, updateKeys] = await Promise.all([
      requestToPromise(tx.objectStore('clocks').getAll()),
      requestToPromise(tx.objectStore('snapshots').getAll()),
      requestToPromise(tx.objectStore('updates').getAllKeys()),
    ]);
    await done;
    /** @type {Map<string, number>} */
    const newest = new Map();
    /** @param {unknown} docId @param {unknown} value */
    const note = (docId, value) => {
      const ms = toDate(/** @type {Date | number} */ (value)).getTime();
      if (typeof docId === 'string' && Number.isFinite(ms)) {
        newest.set(docId, Math.max(newest.get(docId) ?? -Infinity, ms));
      }
    };
    for (const cur of clocks) note(cur.docId, cur.timestamp);
    for (const cur of snapshots) note(cur.docId, cur.updatedAt);
    for (const key of updateKeys) {
      if (Array.isArray(key)) note(key[0], key[1]);
    }
    /** @type {Record<string, Date>} */
    const out = {};
    for (const [docId, ms] of newest) {
      noteClock(docId, ms);
      if (ms > after.getTime()) {
        out[docId] = new Date(ms);
      }
    }
    return out;
  }

  /**
   * @param {string} docId
   */
  async function getDocTimestamp(docId) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const tx = conn.transaction('clocks', 'readonly');
    const done = transactionDone(tx);
    const record = await requestToPromise(tx.objectStore('clocks').get(docId));
    await done;
    return record
      ? { docId: record.docId, timestamp: toDate(record.timestamp) }
      : null;
  }

  /**
   * @param {string} peer
   * @param {string} docId
   * @param {'clock' | 'pulledClock' | 'pushedClock'} field
   */
  async function getPeerField(peer, docId, field) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const tx = conn.transaction('peerClocks', 'readonly');
    const done = transactionDone(tx);
    const record = await requestToPromise(
      tx.objectStore('peerClocks').get([peer, docId])
    );
    await done;
    return record
      ? { docId: record.docId, timestamp: toDate(record[field]) }
      : null;
  }

  /**
   * @param {string} peer
   * @param {'clock' | 'pulledClock' | 'pushedClock'} field
   */
  async function getPeerFieldMap(peer, field) {
    const conn = await openIfExists();
    if (!conn) {
      return {};
    }
    const tx = conn.transaction('peerClocks', 'readonly');
    const done = transactionDone(tx);
    const records = await requestToPromise(
      tx.objectStore('peerClocks').index('peer').getAll(peer)
    );
    await done;
    /** @type {Record<string, Date>} */
    const out = {};
    for (const record of records) {
      out[record.docId] = toDate(record[field]);
    }
    return out;
  }

  /**
   * @param {string} peer
   * @param {{ docId: string, timestamp: Date }} clock
   * @param {'clock' | 'pulledClock' | 'pushedClock'} field
   */
  async function setPeerField(peer, clock, field) {
    const conn = await open();
    const tx = conn.transaction('peerClocks', 'readwrite');
    const done = transactionDone(tx);
    const store = tx.objectStore('peerClocks');
    const record = await requestToPromise(store.get([peer, clock.docId]));
    const nextTs = toDate(clock.timestamp);
    if (!record || toDate(record[field]) < nextTs) {
      const base = record || createPeerClock(peer, clock.docId);
      await requestToPromise(store.put({ ...base, [field]: nextTs }));
    }
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    await done;
  }

  /** @param {AccountScope} account */
  const localSeqPeer = account =>
    `${LOCAL_SEQ_PEER_PREFIX}${formatAccountScope(account)}`;

  /**
   * Returns the pushed `local_seq` watermark of a document for an account:
   * every local update with a sequence number at or below it has a durable
   * acknowledgement from that account's server. Sequence numbers start at 1,
   * so 0 means that no update is acknowledged.
   *
   * @param {AccountScope} account
   * @param {string} docId
   * @returns {Promise<number>}
   */
  async function getPushedLocalSeq(account, docId) {
    const peer = localSeqPeer(account);
    const conn = await openIfExists();
    if (!conn) return 0;
    const tx = conn.transaction('peerClocks', 'readonly');
    const [record] = await Promise.all([
      requestToPromise(tx.objectStore('peerClocks').get([peer, docId])),
      transactionDone(tx),
    ]);
    return record?.pushedLocalSeq ?? 0;
  }

  /**
   * Returns the pushed `local_seq` watermark of each document of an account.
   *
   * @param {AccountScope} account
   * @returns {Promise<Record<string, number>>}
   */
  async function getPushedLocalSeqs(account) {
    const peer = localSeqPeer(account);
    const conn = await openIfExists();
    if (!conn) return {};
    const tx = conn.transaction('peerClocks', 'readonly');
    const [records] = await Promise.all([
      requestToPromise(tx.objectStore('peerClocks').index('peer').getAll(peer)),
      transactionDone(tx),
    ]);
    /** @type {Record<string, number>} */
    const out = {};
    for (const record of records) {
      out[record.docId] = record.pushedLocalSeq ?? 0;
    }
    return out;
  }

  /**
   * Records the durable acknowledgement of local update `localSeq` of a
   * document by an account's server, in one `readwrite` transaction. The
   * watermark moves only across a gap-free run of acknowledged numbers. An
   * acknowledgement above a gap stays in the record until the gap fills. An
   * acknowledgement at or below the watermark changes nothing.
   *
   * @param {AccountScope} account
   * @param {string} docId
   * @param {number} localSeq A positive integer.
   * @returns {Promise<{ pushedLocalSeq: number, advanced: boolean }>}
   */
  async function ackLocalSeq(account, docId, localSeq) {
    if (readonlyMode) {
      throw new Error('Cannot write to readonly IDB storage');
    }
    if (!Number.isSafeInteger(localSeq) || localSeq < 1) {
      throw new TypeError(`local_seq ${localSeq} is not a positive integer`);
    }
    const peer = localSeqPeer(account);
    const conn = await open();
    const tx = conn.transaction('peerClocks', 'readwrite');
    const done = transactionDone(tx);
    const store = tx.objectStore('peerClocks');
    const result = { pushedLocalSeq: 0, advanced: false };
    const read = store.get([peer, docId]);
    read.onsuccess = () => {
      const record = read.result ?? {
        ...createPeerClock(peer, docId),
        pushedLocalSeq: 0,
        ackedAhead: [],
      };
      const before = record.pushedLocalSeq ?? 0;
      let pushed = before;
      const ahead = new Set(/** @type {number[]} */ (record.ackedAhead ?? []));
      const known = localSeq <= pushed || ahead.has(localSeq);
      if (!known) {
        ahead.add(localSeq);
        while (ahead.delete(pushed + 1)) pushed += 1;
        store.put({
          ...record,
          pushedLocalSeq: pushed,
          ackedAhead: [...ahead].sort((a, b) => a - b),
        });
      }
      result.pushedLocalSeq = pushed;
      result.advanced = pushed > before;
      tx.commit?.();
    };
    await done;
    if (result.advanced) postChanges({ watermarksUpdated: true });
    return result;
  }

  /**
   * @param {string} key
   */
  async function getBlob(key) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const tx = conn.transaction(['blobs', 'blobData'], 'readonly');
    const done = transactionDone(tx);
    const [meta, payload] = await Promise.all([
      requestToPromise(tx.objectStore('blobs').get(key)),
      requestToPromise(tx.objectStore('blobData').get(key)),
    ]);
    await done;
    if (!meta || meta.deletedAt || !payload) {
      return null;
    }
    return { ...meta, data: payload.data };
  }

  /**
   * Reads the metadata and bytes of each live blob in one transaction.
   */
  async function getAllBlobRecords() {
    const conn = await openIfExists();
    if (!conn) return [];
    const tx = conn.transaction(['blobs', 'blobData'], 'readonly');
    const [metas, payloads] = await Promise.all([
      requestToPromise(tx.objectStore('blobs').getAll()),
      requestToPromise(tx.objectStore('blobData').getAll()),
      transactionDone(tx),
    ]);
    const data = new Map(payloads.map(record => [record.key, record.data]));
    return metas.flatMap(meta =>
      !meta.deletedAt && data.has(meta.key)
        ? [{ ...meta, data: data.get(meta.key) }]
        : []
    );
  }

  async function getAllBlobsRaw() {
    return new Map(
      (await getAllBlobRecords()).map(({ key, data }) => [key, data])
    );
  }

  /**
   * @param {{ key: string, mime: string, data: Uint8Array }} blob
   */
  async function setBlob(blob) {
    const conn = db ?? (await open());
    const tx = conn.transaction(['blobs', 'blobData'], 'readwrite');
    const metadata = tx.objectStore('blobs').put({
      key: blob.key,
      mime: blob.mime,
      size: blob.data.byteLength,
      createdAt: new Date(now()),
      deletedAt: null,
    });
    const payload = tx.objectStore('blobData').put({
      key: blob.key,
      data: blob.data,
    });
    const written = Promise.all([
      transactionDone(tx),
      requestToPromise(metadata),
      requestToPromise(payload),
    ]);
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    await written;
    postChanges({ blobsUpdated: [blob.key] });
  }

  /**
   * Deletes a blob like 0.27.5 `IndexedDBBlobStorage.delete`: marks the
   * record deleted and keeps the bytes, or removes both when `permanently`
   * is true. A read of a deleted blob returns `null`.
   *
   * @param {string} key
   * @param {boolean} [permanently]
   */
  async function deleteBlob(key, permanently = false) {
    if (readonlyMode) {
      throw new Error('Cannot delete from readonly IDB storage');
    }
    const conn = await open();
    const tx = conn.transaction(['blobs', 'blobData'], 'readwrite');
    const done = transactionDone(tx);
    const blobs = tx.objectStore('blobs');
    if (permanently) {
      blobs.delete(key);
      tx.objectStore('blobData').delete(key);
      tx.commit?.();
    } else {
      const meta = blobs.get(key);
      meta.onsuccess = () => {
        if (meta.result) {
          blobs.put({ ...meta.result, deletedAt: new Date(now()) });
        }
        tx.commit?.();
      };
    }
    await done;
    postChanges({ blobsDeleted: [key] });
  }

  /**
   * Lists `[key, size]` for every non-deleted blob using a single-store `'blobs'` readonly
   * transaction without touching `'blobData'`.
   *
   * @returns {Promise<Array<[string, number]>>}
   */
  async function listBlobSizes() {
    const conn = await openIfExists();
    if (!conn) return [];
    const tx = conn.transaction('blobs', 'readonly');
    const [metas] = await Promise.all([
      requestToPromise(tx.objectStore('blobs').getAll()),
      transactionDone(tx),
    ]);
    /** @type {Array<[string, number]>} */
    const sizes = [];
    for (const meta of metas) {
      if (!meta || meta.deletedAt || typeof meta.key !== 'string') continue;
      const size = Number(meta.size);
      sizes.push([meta.key, Number.isFinite(size) && size > 0 ? size : 0]);
    }
    return sizes;
  }

  /**
   * Best-effort persistence for background-prefetched images. Runs in its own readwrite
   * transaction completely outside `docWrites` FIFO so quota failures never block mandatory
   * document edits or mark `storageFailed`. Tombstoned keys are skipped and reported per-key.
   *
   * @param {Array<{ key: string, mime?: string, data: Uint8Array }>} blobs
   * @param {string} peer
   * @returns {Promise<{ written: string[], skipped: string[], quotaExceeded: boolean }>}
   */
  async function writePrefetchedBlobs(blobs, peer) {
    if (
      !Array.isArray(blobs) ||
      !blobs.length ||
      readonlyMode ||
      !db ||
      closed ||
      !peer
    ) {
      return { written: [], skipped: [], quotaExceeded: false };
    }
    /** @type {string[]} */
    const written = [];
    /** @type {string[]} */
    const skipped = [];
    try {
      const tx = db.transaction(['blobs', 'blobData', 'blobSync'], 'readwrite');
      const blobsStore = tx.objectStore('blobs');
      const dataStore = tx.objectStore('blobData');
      const syncStore = tx.objectStore('blobSync');
      let requestError;
      const done = new Promise((resolve, reject) => {
        tx.oncomplete = () => resolve();
        tx.onerror = event => {
          const error = event.target?.error;
          if (error?.name !== 'AbortError') requestError ??= error;
        };
        tx.onabort = () =>
          reject(
            requestError ||
              tx.error ||
              new Error('IndexedDB prefetch transaction aborted')
          );
      });
      let waiting = blobs.length;
      for (const item of blobs) {
        const check = blobsStore.get(item.key);
        check.onsuccess = () => {
          if (check.result?.deletedAt) {
            skipped.push(item.key);
          } else {
            const ts = new Date(now());
            blobsStore.put({
              key: item.key,
              mime: item.mime ?? 'application/octet-stream',
              size: item.data.byteLength,
              createdAt: ts,
              deletedAt: null,
            });
            dataStore.put({ key: item.key, data: item.data });
            syncStore.put({
              peer,
              key: item.key,
              uploadedAt: ts,
            });
            written.push(item.key);
          }
          waiting -= 1;
          if (!waiting) tx.commit?.();
        };
      }
      await done;
      if (written.length) {
        postChanges({ blobsPrefetched: written });
      }
      return { written, skipped, quotaExceeded: false };
    } catch (error) {
      return {
        written: [],
        skipped: [],
        quotaExceeded: error?.name === 'QuotaExceededError',
      };
    }
  }

  /**
   * Reads the metadata and bytes of each live blob whose upload to `peer`
   * waits for a receipt.
   *
   * @param {string} peer
   * @returns {Promise<Array<{ key: string, mime: string, data: Uint8Array }>>}
   */
  async function listPendingBlobUploads(peer) {
    const conn = await openIfExists();
    if (!conn) return [];
    const tx = conn.transaction(['blobSync', 'blobs', 'blobData'], 'readonly');
    const done = transactionDone(tx);
    /** @type {Array<{ key: string, mime: string, data: Uint8Array }>} */
    const blobs = [];
    const metaStore = tx.objectStore('blobs');
    const dataStore = tx.objectStore('blobData');
    const rows = tx.objectStore('blobSync').index('peer').getAll(peer);
    rows.onsuccess = () => {
      for (const { key, uploadedAt } of rows.result) {
        if (uploadedAt) continue;
        const meta = metaStore.get(key);
        meta.onsuccess = () => {
          if (!meta.result || meta.result.deletedAt) return;
          const payload = dataStore.get(key);
          payload.onsuccess = () => {
            if (payload.result) {
              blobs.push({
                key,
                mime: meta.result.mime,
                data: payload.result.data,
              });
            }
          };
        };
      }
    };
    await done;
    return blobs;
  }

  /**
   * @param {string} peer
   * @param {string} key
   * @param {Date | null} uploadedAt
   */
  async function setBlobUploadedAt(peer, key, uploadedAt) {
    const conn = await open();
    const tx = conn.transaction('blobSync', 'readwrite');
    const done = transactionDone(tx);
    await requestToPromise(
      tx.objectStore('blobSync').put({ peer, key, uploadedAt })
    );
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    await done;
  }

  /**
   * @param {string} peer
   * @param {string} key
   * @returns {Promise<Date | null>}
   */
  async function getBlobUploadedAt(peer, key) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const tx = conn.transaction('blobSync', 'readonly');
    const done = transactionDone(tx);
    const record = await requestToPromise(
      tx.objectStore('blobSync').get([peer, key])
    );
    await done;
    return record?.uploadedAt ? toDate(record.uploadedAt) : null;
  }

  /**
   * @param {string} docId
   */
  async function getDocIndexedClock(docId) {
    const conn = await openIfExists();
    if (!conn) {
      return null;
    }
    const tx = conn.transaction('indexerSync', 'readonly');
    const done = transactionDone(tx);
    const record = await requestToPromise(
      tx.objectStore('indexerSync').get(docId)
    );
    await done;
    return record
      ? {
          docId: record.docId,
          timestamp: toDate(record.indexedClock),
          indexerVersion: record.indexerVersion ?? 0,
        }
      : null;
  }

  /**
   * @param {{ docId: string, timestamp: Date, indexerVersion?: number }} clock
   */
  async function setDocIndexedClock(clock) {
    const conn = await open();
    const tx = conn.transaction('indexerSync', 'readwrite');
    const done = transactionDone(tx);
    await requestToPromise(
      tx.objectStore('indexerSync').put({
        docId: clock.docId,
        indexedClock: toDate(clock.timestamp),
        indexerVersion: clock.indexerVersion ?? 0,
      })
    );
    if (typeof tx.commit === 'function') {
      tx.commit();
    }
    await done;
  }

  /**
   * @param {(update: any, origin?: string) => void} callback
   */
  function subscribeDocUpdate(callback) {
    updateListeners.add(callback);
    return () => {
      updateListeners.delete(callback);
    };
  }

  /**
   * @param {(docId: string) => void} callback
   */
  function subscribeDocDelete(callback) {
    deleteListeners.add(callback);
    return () => {
      deleteListeners.delete(callback);
    };
  }

  /**
   * Calls `callback` with the IDs that each transaction of another
   * connection (another tab, or another storage object of this page) changed.
   *
   * @param {(changes: StorageChanges) => void} callback
   */
  function subscribeChanges(callback) {
    changeListeners.add(callback);
    return () => {
      changeListeners.delete(callback);
    };
  }

  /**
   * Updates the CRDT `mergeUpdates` callback after Wasm initialization.
   *
   * @param {{ mergeUpdates?: ((updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array>) | null }} codecs
   */
  function setCrdtCodecs(codecs) {
    if (codecs && 'mergeUpdates' in codecs) {
      configuredMergeUpdates =
        typeof codecs.mergeUpdates === 'function' ? codecs.mergeUpdates : null;
    }
  }

  return {
    dbName,
    channelName,
    version: IDB_SCHEMA_VERSION,
    open,
    close,
    setCrdtCodecs,
    createDocIfMissing,
    pushDocUpdate,
    pushDocUpdatesBatch,
    writeDocOpsNow,
    retryPausedWrites,
    getDoc,
    getDocRaw,
    getAllDocsRaw,
    readDesktopReplica,
    desktopRevision,
    readDesktopDocs,
    listDesktopPending,
    getTier1DocsRaw,
    getDocsByIdsRaw,
    listDocIds,
    compactDocWithMerged,
    deleteDoc,
    getDocTimestamps,
    getDocTimestamp,
    getPeerRemoteClock: (peer, docId) => getPeerField(peer, docId, 'clock'),
    getPeerRemoteClocks: peer => getPeerFieldMap(peer, 'clock'),
    setPeerRemoteClock: (peer, clock) => setPeerField(peer, clock, 'clock'),
    getPeerPulledRemoteClock: (peer, docId) =>
      getPeerField(peer, docId, 'pulledClock'),
    getPeerPulledRemoteClocks: peer => getPeerFieldMap(peer, 'pulledClock'),
    setPeerPulledRemoteClock: (peer, clock) =>
      setPeerField(peer, clock, 'pulledClock'),
    getPeerPushedClock: (peer, docId) =>
      getPeerField(peer, docId, 'pushedClock'),
    getPeerPushedClocks: peer => getPeerFieldMap(peer, 'pushedClock'),
    setPeerPushedClock: (peer, clock) =>
      setPeerField(peer, clock, 'pushedClock'),
    getPushedLocalSeq,
    getPushedLocalSeqs,
    ackLocalSeq,
    getBlob,
    getAllBlobsRaw,
    getAllBlobRecords,
    listBlobSizes,
    writePrefetchedBlobs,
    setBlob,
    deleteBlob,
    getBlobUploadedAt,
    setBlobUploadedAt,
    listPendingBlobUploads,
    getDocIndexedClock,
    setDocIndexedClock,
    subscribeDocUpdate,
    subscribeDocDelete,
    subscribeChanges,
  };
}

/**
 * Grants outbound cloud writes while this tab holds the exclusive Web Lock.
 * Local storage and its change notifications work independently of this lease.
 *
 * @param {{
 *   dbName: string,
 *   onLeadershipChange?: (isLeader: boolean) => void,
 *   locks?: Pick<LockManager, 'request'> | null,
 * }} options
 */
export function createReplicatorLease(options) {
  const locks =
    options.locks !== undefined ? options.locks : globalThis.navigator?.locks;
  const controller = new AbortController();
  /** @type {'locks' | 'readonly'} */
  let mode = typeof locks?.request === 'function' ? 'locks' : 'readonly';
  let leader = false;
  /** @type {(() => void) | undefined} */
  let unlock;

  /** @param {boolean} next */
  const setLeader = next => {
    if (leader === next) return;
    leader = next;
    try {
      options.onLeadershipChange?.(next);
    } catch (error) {
      console.error('A replicator leadership listener failed', error);
    }
  };

  const canReplicateWrites = () => mode === 'locks' && leader;
  if (mode === 'locks') {
    try {
      void locks
        .request(
          formatReplicatorLockName(options.dbName),
          { mode: 'exclusive', signal: controller.signal },
          lock => {
            if (!lock || controller.signal.aborted) return;
            const held = new Promise(resolve => {
              unlock = () => resolve(undefined);
            });
            setLeader(true);
            return held;
          }
        )
        .catch(() => {
          mode = 'readonly';
          setLeader(false);
        });
    } catch {
      mode = 'readonly';
      setLeader(false);
    }
  }

  return {
    get mode() {
      return mode;
    },
    isLeader: canReplicateWrites,
    canReplicateWrites,
    release() {
      if (controller.signal.aborted) return;
      controller.abort();
      setLeader(false);
      unlock?.();
      unlock = undefined;
    },
  };
}

/**
 * Creates a strictly read-only fallback reader for legacy Web IndexedDB V1
 * databases (`affine-local` for docs and `${workspaceId}_blob` for blobs),
 * aligned with `local.ts:197-210` and `nbstore/src/impls/idb/v1/*`.
 *
 * Never creates an empty V1 database when none exists, and never mutates V1
 * data. Listing subdocs of a non-empty V1 root requires an `extractSubdocIds`
 * callback (wired to the main `playground` Wasm bundle in `host.js`) or explicit `opts.subdocIds`.
 *
 * @param {{
 *   workspaceId: string,
 *   indexedDB?: IDBFactory,
 *   mergeUpdates?: (updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array>,
 *   extractSubdocIds?: (rootUpdates: Uint8Array[]) => Iterable<string> | Promise<Iterable<string>>,
 * }} options
 */
export function createIdbV1ReadonlyReader(options) {
  const workspaceId = options.workspaceId;
  const factory = options.indexedDB || globalThis.indexedDB;
  let configuredMergeUpdates =
    typeof options.mergeUpdates === 'function' ? options.mergeUpdates : null;
  let configuredExtractSubdocIds =
    typeof options.extractSubdocIds === 'function'
      ? options.extractSubdocIds
      : null;
  const blobDbName = `${workspaceId}_blob`;

  /**
   * Opens an existing V1 database strictly read-only. Never creates an object
   * store or empty database when the database does not already exist (even on
   * runtimes without `indexedDB.databases()`).
   *
   * @param {string} dbName
   * @param {string} storeName
   * @returns {Promise<IDBDatabase | null>}
   */
  async function openExistingV1(dbName, storeName) {
    if (!factory || typeof factory.open !== 'function') {
      return null;
    }
    if (typeof factory.databases === 'function') {
      const list = await factory.databases();
      if (!list.some(entry => entry.name === dbName)) {
        return null;
      }
    }
    return new Promise((resolve, reject) => {
      let abortedMissing = false;
      const req = factory.open(dbName, 1);
      req.onupgradeneeded = event => {
        const target = /** @type {IDBOpenDBRequest} */ (event.target || req);
        const oldVersion =
          typeof event.oldVersion === 'number' ? event.oldVersion : 0;
        if (
          oldVersion === 0 ||
          !target.result?.objectStoreNames?.contains(storeName)
        ) {
          abortedMissing = true;
          target.transaction?.abort?.();
        }
      };
      req.onsuccess = () => {
        const db = req.result;
        if (abortedMissing || !db || !db.objectStoreNames.contains(storeName)) {
          db?.close?.();
          resolve(null);
          return;
        }
        resolve(db);
      };
      req.onerror = () => {
        if (abortedMissing) {
          resolve(null);
          return;
        }
        reject(req.error || new Error(`Failed to open V1 DB ${dbName}`));
      };
    });
  }

  /**
   * Reads raw unmerged update frames for one document from V1 `affine-local`
   * (`workspace` store).
   *
   * @param {string} docId
   * @returns {Promise<{ docId: string, updates: Uint8Array[], timestamp: Date } | null>}
   */
  async function getV1DocRaw(docId) {
    const db = await openExistingV1(V1_DOC_DB_NAME, 'workspace');
    if (!db) {
      return null;
    }
    try {
      const tx = db.transaction('workspace', 'readonly');
      const done = transactionDone(tx);
      const record = await requestToPromise(
        tx.objectStore('workspace').get(docId)
      );
      await done;
      if (!record || !Array.isArray(record.updates) || !record.updates.length) {
        return null;
      }
      return {
        docId,
        updates: record.updates.map(entry => entry.update),
        timestamp: V1_CONST_TIMESTAMP,
      };
    } finally {
      db.close();
    }
  }

  /**
   * Reads one document from V1 `affine-local` (`workspace` store).
   * Requires `mergeUpdates` when more than one CRDT update exists.
   *
   * @param {string} docId
   * @param {{ mergeUpdates?: (updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array> }} [opts]
   */
  async function getV1Doc(docId, opts = {}) {
    const raw = await getV1DocRaw(docId);
    if (!raw) {
      return null;
    }
    const merger =
      typeof opts.mergeUpdates === 'function'
        ? opts.mergeUpdates
        : configuredMergeUpdates;
    if (raw.updates.length > 1 && !merger) {
      throw new TypeError(
        'mergeUpdates callback is required to merge multiple V1 CRDT updates; use getV1DocRaw() for raw frames'
      );
    }
    const bin =
      raw.updates.length === 1 ? raw.updates[0] : await merger(raw.updates);
    return {
      docId,
      bin,
      timestamp: raw.timestamp,
    };
  }

  /**
   * Lists V1 document keys belonging to `workspaceId` in `affine-local`.
   * Matches root doc, top-level page `subdoc.guid` keys extracted from root
   * doc (or supplied via `opts.subdocIds`) that exist in `workspace`,
   * `db$<spaceId>$...`, and 3- or 4-segment
   * `userdata$<uid>$<spaceId>[$<docOrTable>]` keys.
   *
   * @param {{
   *   subdocIds?: Iterable<string>,
   *   extractSubdocIds?: (rootUpdates: Uint8Array[]) => Iterable<string> | Promise<Iterable<string>>,
   * }} [opts]
   * @returns {Promise<string[]>}
   */
  async function listV1DocIds(opts = {}) {
    const db = await openExistingV1(V1_DOC_DB_NAME, 'workspace');
    if (!db) {
      return [];
    }
    try {
      const tx = db.transaction('workspace', 'readonly');
      const done = transactionDone(tx);
      const store = tx.objectStore('workspace');
      const extractor =
        typeof opts.extractSubdocIds === 'function'
          ? opts.extractSubdocIds
          : configuredExtractSubdocIds;
      const [rawKeys, rootRecord] = await Promise.all([
        requestToPromise(store.getAllKeys()),
        requestToPromise(store.get(workspaceId)),
      ]);
      await done;
      const keys = rawKeys.map(String);
      const keySet = new Set(keys);
      /** @type {Uint8Array[]} */
      const rootUpdates =
        rootRecord && Array.isArray(rootRecord.updates)
          ? rootRecord.updates.map(entry => entry.update)
          : [];

      /** @type {Set<string>} */
      const matched = new Set();
      if (keySet.has(workspaceId)) {
        matched.add(workspaceId);
      }
      if (opts.subdocIds) {
        for (const subId of opts.subdocIds) {
          if (typeof subId === 'string' && subId && keySet.has(subId)) {
            matched.add(subId);
          }
        }
      }
      if (rootUpdates.length && !opts.subdocIds) {
        if (!extractor) {
          throw new TypeError(
            'extractSubdocIds callback is required to inspect non-empty V1 root CRDT updates'
          );
        }
        const extracted = await extractor(rootUpdates);
        if (extracted) {
          for (const subId of extracted) {
            if (typeof subId === 'string' && subId && keySet.has(subId)) {
              matched.add(subId);
            }
          }
        }
      }

      const escaped = workspaceId.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      const userDataRe = new RegExp(
        `^userdata\\$[\\w-]+\\$${escaped}(?:\\$[^$]+)?$`
      );
      for (const key of keys) {
        if (key.startsWith(`db$${workspaceId}$`) || userDataRe.test(key)) {
          matched.add(key);
        }
      }
      return [...matched];
    } finally {
      db.close();
    }
  }

  /**
   * Reads one blob from V1 `${workspaceId}_blob` (`blob` store).
   *
   * @param {string} key
   */
  async function getV1Blob(key) {
    const db = await openExistingV1(blobDbName, 'blob');
    if (!db) {
      return null;
    }
    try {
      const tx = db.transaction('blob', 'readonly');
      const done = transactionDone(tx);
      const raw = await requestToPromise(tx.objectStore('blob').get(key));
      await done;
      if (!raw) {
        return null;
      }
      const data = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
      return {
        key,
        mime: '',
        data,
        createdAt: V1_CONST_TIMESTAMP,
      };
    } finally {
      db.close();
    }
  }

  /**
   * Updates CRDT merge/extraction callbacks after Wasm initialization.
   *
   * @param {{ mergeUpdates?: ((updates: Uint8Array[]) => Uint8Array | Promise<Uint8Array>) | null, extractSubdocIds?: ((rootUpdates: Uint8Array[]) => Iterable<string> | Promise<Iterable<string>>) | null }} codecs
   */
  function setCrdtCodecs(codecs) {
    if (codecs && 'mergeUpdates' in codecs) {
      configuredMergeUpdates =
        typeof codecs.mergeUpdates === 'function' ? codecs.mergeUpdates : null;
    }
    if (codecs && 'extractSubdocIds' in codecs) {
      configuredExtractSubdocIds =
        typeof codecs.extractSubdocIds === 'function'
          ? codecs.extractSubdocIds
          : null;
    }
  }

  return Object.freeze({
    readonly: true,
    workspaceId,
    getV1Doc,
    getV1DocRaw,
    listV1DocIds,
    getV1Blob,
    setCrdtCodecs,
  });
}

/**
 * Buffers pending CRDT updates and commits them in a real same-origin IDB
 * transaction (`oncomplete`). If the IDB transaction fails or aborts, all
 * pending writes stay intact in the buffer so navigation/handoff can abort
 * without losing user edits.
 *
 * @param {ReturnType<typeof createIdbWorkspaceStorage>} storage
 */
export function createPendingWriteFlusher(storage) {
  /** @type {PendingDocWrite[]} */
  let queue = [];
  /** @type {Promise<{ ok: boolean, flushedCount: number, pendingCount: number, error?: string }> | null} */
  let activeFlush = null;

  /** @param {PendingDocWrite} write */
  function enqueue(write) {
    queue.push(write);
  }

  /**
   * Drains all buffered writes sequentially in a single-flight loop so
   * overlapping `flush()` calls never duplicate commits or drop items enqueued
   * while a batch transaction is in flight.
   *
   * @returns {Promise<{ ok: boolean, flushedCount: number, pendingCount: number, error?: string }>}
   */
  async function drainLoop() {
    let totalFlushed = 0;
    while (queue.length > 0) {
      const batch = queue.slice();
      try {
        await storage.pushDocUpdatesBatch(batch);
        queue = queue.slice(batch.length);
        totalFlushed += batch.length;
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        return {
          ok: false,
          flushedCount: totalFlushed,
          pendingCount: queue.length,
          error: message,
        };
      }
    }
    return {
      ok: true,
      flushedCount: totalFlushed,
      pendingCount: queue.length,
    };
  }

  /**
   * Flushes all buffered writes into real IDB transactions with single-flight
   * serialization. Loops until both `queue` and any in-flight drain finish so
   * items enqueued right as an earlier flush settles are always persisted
   * before this promise resolves. Retains uncommitted writes if commit fails.
   *
   * @returns {Promise<{ ok: boolean, flushedCount: number, pendingCount: number, error?: string }>}
   */
  async function flush() {
    let totalFlushed = 0;
    while (queue.length > 0 || activeFlush) {
      if (!activeFlush) {
        const p = drainLoop();
        activeFlush = p;
        try {
          const r = await p;
          totalFlushed += r.flushedCount;
          if (!r.ok) {
            return {
              ok: false,
              flushedCount: totalFlushed,
              pendingCount: queue.length,
              error: r.error,
            };
          }
        } finally {
          if (activeFlush === p) {
            activeFlush = null;
          }
        }
      } else {
        const r = await activeFlush;
        if (!r.ok) {
          return r;
        }
      }
    }
    return {
      ok: true,
      flushedCount: totalFlushed,
      pendingCount: queue.length,
    };
  }

  return {
    enqueue,
    flush,
    pendingCount: () => queue.length,
    isFlushing: () => activeFlush !== null,
    peekPending: () => queue.slice(),
  };
}

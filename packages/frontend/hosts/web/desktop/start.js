import { installAudioHostBridge } from '../src/audio-client.js';
import {
  fetchTrackedFont,
  fetchTrackedWasm,
  lookupManifestRawBytes,
} from '../src/boot-progress.js';
import { createWebHttpTransport } from '../src/cloud-transport.js';
import { createLanguagePoolLoader } from '../src/i18n-pools.js';
import {
  createIdbWorkspaceStorage,
  formatIdbName,
} from '../src/idb-storage.js';
import { resolveIllustrationAssetUrl } from '../src/worker-loader.js';
import { createDesktopCloud } from './cloud.js';
import { installDesktopExternalDrop } from './external-drop.js';
import {
  bootstrapOpenInApp,
  buildDesktopAppDeepLink,
  OPEN_LINK_MODE_KEY,
  readOpenLinkMode,
  resolveDesktopAppTarget,
  writeOpenLinkMode,
} from './open-in-app.js';

export {
  bootstrapOpenInApp,
  buildDesktopAppDeepLink,
  OPEN_LINK_MODE_KEY,
  readOpenLinkMode,
  resolveDesktopAppTarget,
  writeOpenLinkMode,
};

const defaultFonts = [
  'Inter-VariableFont_slnt,wght.ttf',
  'IBMPlexMono-Regular.ttf',
  'IBMPlexMono-Bold.ttf',
  'IBMPlexMono-Italic.ttf',
  'IBMPlexMono-BoldItalic.ttf',
  'NotoSansArabic-Regular.ttf',
  'NotoSansHebrew-Regular.ttf',
].map(name => '/assets/fonts/' + name);

const serifFonts = {
  serif: '/assets/fonts/SourceSerif4-VariableFont_opsz,wght.ttf',
  serifItalic: '/assets/fonts/SourceSerif4-Italic-VariableFont_opsz,wght.ttf',
};

export function desktopFontUrls(manifest, legacyFonts) {
  const base = [
    'latin',
    'mono',
    'monoBold',
    'monoItalic',
    'monoBoldItalic',
    'arabic',
    'hebrew',
  ].map(key => manifest?.[key]);
  const hasManifest = base.every(url => typeof url === 'string' && url.length);
  const urls = hasManifest ? base : [...(legacyFonts ?? defaultFonts)];
  for (const [key, fallback] of Object.entries(serifFonts)) {
    const url = manifest?.[key];
    if (typeof url === 'string' && url.length) {
      urls.push(url);
    } else if (!hasManifest && legacyFonts == null) {
      urls.push(fallback);
    }
  }
  return [...new Set(urls)];
}

async function fetchFont(url) {
  const response = await fetch(url);
  if (!response.ok)
    throw new Error(`Font ${url} returned HTTP ${response.status}`);
  return new Uint8Array(await response.arrayBuffer());
}

/**
 * Opens the IndexedDB document store of each desktop workspace and reads every
 * stored update frame, and the stored media of each workspace that holds a
 * document. Returns `null` when the browser gives no IndexedDB, so the desktop
 * runs in memory only.
 *
 * With `lazyTier1`, the store reads at startup only the frames that the first
 * screen needs (`getTier1DocsRaw`): the workspace root, the `db$*` and
 * `userdata$*` tables, and the documents of `initialDocIdsByWorkspace`. It
 * reads no media at startup. `loadDocFrames`, `loadBlob`, and
 * `listStoredDocIds` read the other documents and media on demand, in both
 * modes. They apply the changes that this store holds and that have not
 * committed yet on top of the stored data, so a read never loses a change.
 *
 * The media, updates, and deletions queued in one task go to IndexedDB in one
 * transaction per workspace that issues every request at once
 * (`writeDocOpsNow`), so media and the document updates that refer to it
 * commit or roll back together, and a `flush()` from a `pagehide` handler can
 * commit while the page unloads. After a quota failure, a workspace keeps its
 * changes in call order and starts no transaction until a deletion, a
 * `retryBlobWrites()`, or a `flush()` writes all of them in one transaction.
 *
 * @param {string[]} workspaceIds
 * @param {{
 *   indexedDB?: IDBFactory,
 *   location?: Location,
 *   history?: History,
 *   localStorage?: Storage,
 *   BroadcastChannel?: typeof BroadcastChannel,
 *   now?: () => number,
 *   setTimeout?: typeof setTimeout,
 *   clearTimeout?: typeof clearTimeout,
 *   lazyTier1?: boolean,
 *   initialDocIdsByWorkspace?: Record<string, string[]>,
 * }} [env]
 * @param {{ forgetStore: (dbName: string) => Promise<void> }} [search] The
 * block search, which drops the index of a deleted workspace.
 */
export async function openDesktopStore(workspaceIds, env = globalThis, search) {
  const indexedDB = env.indexedDB;
  if (!indexedDB || typeof indexedDB.open !== 'function') return null;
  /** @type {() => void} */
  let markSeeded = () => {};
  /** @typedef {{ docId: string, bin: Uint8Array } | { docId: string, delete: true }} DocOp */
  /** @typedef {{ blobKey: string, data: Uint8Array } | { blobKey: string, removed: true }} BlobOp */
  /**
   * A change of a workspace from the call that queued it until it and every
   * earlier change commit. `committed` turns true in the `complete` event of
   * the transaction that writes the change, or when a later committed change
   * replaces it.
   *
   * @typedef {{ op: DocOp | BlobOp, committed: boolean }} PendingChange
   */
  /**
   * @typedef {{
   *   id: string,
   *   storage: ReturnType<typeof createIdbWorkspaceStorage>,
   *   opening: Promise<void> | null | undefined,
   *   cancelOpen?: () => void,
   *   ops: DocOp[],
   *   blobs: Map<string, BlobOp>,
   *   pending: PendingChange[],
   *   deleted: boolean,
   * }} WorkspaceSlot
   */
  /** @type {Map<string, WorkspaceSlot>} */
  const slots = new Map();
  /** @type {Map<string, Promise<void>>} */
  const pendingDeletes = new Map();
  /** @param {WorkspaceSlot} slot */
  const isCurrent = slot => !slot.deleted && slots.get(slot.id) === slot;

  /** @returns {WorkspaceSlot} */
  const getSlot = id => {
    const current = slots.get(id);
    if (current) return current;

    /** @type {WorkspaceSlot} */
    const slot = {
      id,
      storage: createIdbWorkspaceStorage({
        flavour: 'local',
        type: 'workspace',
        id,
        indexedDB,
        BroadcastChannelImpl: env.BroadcastChannel,
        now: env.now,
        setTimeout: env.setTimeout,
        clearTimeout: env.clearTimeout,
        onDocWriteFailure: () => {
          if (isCurrent(slot)) markSeeded();
        },
        onDocOpsCommitted: ops => commitPending(slot, ops),
      }),
      // Undefined before the first open and null after the open succeeds.
      opening: undefined,
      ops: [],
      blobs: new Map(),
      pending: [],
      deleted: false,
    };
    slots.set(id, slot);
    return slot;
  };

  /** @param {WorkspaceSlot} slot */
  const openSlot = slot => {
    const priorDelete = pendingDeletes.get(slot.id);
    /** @type {Promise<void>} */
    const opening = new Promise((resolve, reject) => {
      slot.cancelOpen = resolve;
      const begin = () => {
        if (!isCurrent(slot)) return;
        void slot.storage.open().then(
          () => {
            if (isCurrent(slot)) {
              slot.opening = null;
              slot.cancelOpen = undefined;
              resolve();
            } else {
              slot.storage.close();
            }
          },
          error => {
            if (isCurrent(slot)) {
              slots.delete(slot.id);
              slot.cancelOpen = undefined;
              slot.storage.close();
              reject(error);
            }
          }
        );
      };
      if (priorDelete) void priorDelete.then(begin);
      else begin();
    });
    slot.opening = opening;
    return opening;
  };

  /** @type {Map<string, Map<string, Uint8Array[]>>} */
  const frames = new Map();
  /** @type {Map<string, Map<string, Uint8Array>>} */
  const initialBlobs = new Map();
  const lazy = env.lazyTier1 === true;
  try {
    for (const id of new Set(workspaceIds)) {
      const slot = getSlot(id);
      await openSlot(slot);
      const { storage } = slot;
      const docs = lazy
        ? await storage.getTier1DocsRaw({
            includeDocIds: env.initialDocIdsByWorkspace?.[id] ?? [],
          })
        : await storage.getAllDocsRaw();
      frames.set(id, docs);
      // No document of an empty workspace refers to the stored media.
      initialBlobs.set(
        id,
        !lazy && docs.size ? await storage.getAllBlobsRaw() : new Map()
      );
    }
  } catch (error) {
    console.error('AFFiNE Desktop keeps this session in memory only', error);
    for (const { storage } of slots.values()) storage.close();
    return null;
  }

  /** Workspaces with changes since their last write started. */
  /** @type {Set<WorkspaceSlot>} */
  const ready = new Set();
  /** @type {Set<Promise<void>>} */
  const inFlight = new Set();
  /** @type {Set<Set<Promise<void>>>} */
  const flushes = new Set();
  /** Workspaces that the store held no document of and that no write committed to yet. */
  const unseeded = new Set(workspaceIds.filter(id => !frames.get(id)?.size));
  /** @type {Promise<void>} */
  const seeded = unseeded.size
    ? new Promise(resolve => {
        markSeeded = resolve;
      })
    : Promise.resolve();

  const writeFailed = error => {
    if (error?.name !== 'QuotaExceededError') {
      console.error('AFFiNE Desktop could not save a change', error);
    }
    markSeeded();
  };

  let flushScheduled = false;
  const scheduleFlush = () => {
    if (flushScheduled) return;
    flushScheduled = true;
    queueMicrotask(() => {
      flushScheduled = false;
      writeWorkspaces(ready);
    });
  };

  /** @param {WorkspaceSlot} slot */
  const changed = slot => {
    ready.add(slot);
    scheduleFlush();
  };

  /**
   * Queues a blob change in place of the change of the same key that has
   * not started: that change never commits.
   *
   * @param {string} workspaceId
   * @param {BlobOp} op
   */
  const queueBlob = (workspaceId, op) => {
    const slot = getSlot(workspaceId);
    const replaced = slot.blobs.get(op.blobKey);
    slot.blobs.set(op.blobKey, op);
    if (replaced !== undefined) {
      const index = slot.pending.findIndex(change => change.op === replaced);
      if (index >= 0) slot.pending.splice(index, 1);
    }
    slot.pending.push({ op, committed: false });
    changed(slot);
  };

  const enqueue = (workspaceId, op) => {
    const slot = getSlot(workspaceId);
    slot.ops.push(op);
    slot.pending.push({ op, committed: false });
    changed(slot);
  };

  /**
   * Marks the changes of `ops` committed, with each earlier change that a
   * committed deletion of its document or a committed blob of its key
   * replaces, and drops the committed changes at the start of the list. The
   * storage calls it in the `complete` event of the write transaction, so a
   * read transaction that completes later sees each change that it marks.
   *
   * @param {WorkspaceSlot} slot
   * @param {Array<DocOp | BlobOp>} ops
   */
  /** The write transactions that committed, for the block search. */
  let committedWrites = 0;
  const commitPending = (slot, ops) => {
    committedWrites += 1;
    const sent = new Set(ops);
    const blobs = new Set();
    const deletedDocs = new Set();
    for (let index = slot.pending.length - 1; index >= 0; index--) {
      const change = slot.pending[index];
      const { op } = change;
      if (sent.has(op)) {
        change.committed = true;
        if ('blobKey' in op) blobs.add(op.blobKey);
        if ('delete' in op) deletedDocs.add(op.docId);
      } else if (
        'blobKey' in op ? blobs.has(op.blobKey) : deletedDocs.has(op.docId)
      ) {
        change.committed = true;
      }
    }
    let start = 0;
    while (slot.pending[start]?.committed) start += 1;
    slot.pending.splice(0, start);
  };

  /**
   * Reads stored data with `read` and returns it with the changes that were
   * pending when the read completed. A write transaction that completes
   * before the read transaction completes started before it, so its changes
   * are in the stored data and are marked committed.
   *
   * A workspace that this store has not opened has no data to read.
   *
   * @template T
   * @param {string} workspaceId
   * @param {(storage: WorkspaceSlot['storage']) => Promise<T>} read
   * @returns {Promise<{ stored: T | null, pending: PendingChange[] }>}
   */
  const readWithPending = async (workspaceId, read) => {
    const slot = slots.get(workspaceId);
    if (!slot) return { stored: null, pending: [] };
    try {
      const stored = await read(slot.storage);
      if (isCurrent(slot)) return { stored, pending: slot.pending.slice() };
    } catch (error) {
      if (isCurrent(slot)) throw error;
    }
    return { stored: null, pending: [] };
  };

  /**
   * Applies the pending changes of a document to its stored frames. Without
   * an uncommitted deletion, the uncommitted updates follow the stored
   * frames. A failed deletion is written again with the updates that
   * committed after it, so from the first uncommitted deletion on, every
   * change of the document applies to empty frames.
   *
   * @param {PendingChange[]} pending
   * @param {string} docId
   * @param {Uint8Array[]} stored
   * @returns {Uint8Array[]}
   */
  const applyPending = (pending, docId, stored) => {
    const changes = pending.filter(
      change => 'docId' in change.op && change.op.docId === docId
    );
    const start = changes.findIndex(
      change => !change.committed && 'delete' in change.op
    );
    let frames = start < 0 ? [...stored] : [];
    for (const [index, { op, committed }] of changes.entries()) {
      if (start < 0 ? committed : index < start) continue;
      if ('delete' in op) frames = [];
      else if ('bin' in op) frames.push(op.bin);
    }
    return frames;
  };

  const finishSeed = id => {
    if (unseeded.delete(id) && !unseeded.size) markSeeded();
  };

  /** @type {Set<string>} */
  const explicitlyRegistered = new Set(workspaceIds);
  const isRegisteredWorkspace = id => {
    if (explicitlyRegistered.has(id)) return true;
    try {
      const raw = env.localStorage?.getItem('affine.desktop.workspaceRegistry');
      if (!raw) return false;
      const entries = JSON.parse(raw);
      return Array.isArray(entries) && entries.some(entry => entry?.id === id);
    } catch {
      return false;
    }
  };
  /**
   * Starts one transaction per workspace with its queued media and document
   * changes. With `retry`, it also writes the changes that a workspace keeps
   * after a quota failure, in the same transaction.
   *
   * @param {Iterable<WorkspaceSlot>} workspaces
   * @param {boolean} [retry]
   */
  const writeWorkspaces = (workspaces, retry = false) => {
    for (const slot of workspaces) {
      ready.delete(slot);
      if (!isCurrent(slot)) continue;

      const ops = [...slot.blobs.values(), ...slot.ops];
      slot.blobs.clear();
      slot.ops.length = 0;
      const { id, storage } = slot;
      if (slot.opening === undefined && !isRegisteredWorkspace(id)) {
        slots.delete(id);
        writeFailed(new Error(`Unknown desktop workspace ${id}`));
        continue;
      }
      const writeOps = () => {
        if (!isCurrent(slot)) return null;
        const sent = ops.length ? storage.writeDocOpsNow(ops) : null;
        const replay = retry ? storage.retryPausedWrites() : null;
        // A paused workspace keeps `sent` for the replay and rejects it at once.
        if (replay && sent) void sent.catch(() => {});
        return replay ?? sent;
      };

      let write;
      try {
        if (slot.opening === null) {
          write = writeOps();
        } else if (ops.length) {
          write = (slot.opening ?? openSlot(slot)).then(writeOps);
        }
      } catch (error) {
        write = Promise.reject(error);
      }
      if (!write) continue;
      const written = write
        .then(
          () => {
            if (isCurrent(slot)) finishSeed(id);
          },
          error => {
            if (slot.deleted) return;
            writeFailed(error);
            throw error;
          }
        )
        .finally(() => inFlight.delete(written));
      inFlight.add(written);
      for (const writes of flushes) writes.add(written);
      void written.catch(() => {});
    }
  };

  const flush = () => {
    const writes = new Set(inFlight);
    flushes.add(writes);
    const flushed = (async () => {
      try {
        writeWorkspaces(slots.values(), true);
        while (writes.size) {
          const batch = [...writes];
          writes.clear();
          await Promise.all(batch);
          writeWorkspaces(ready);
        }
      } finally {
        flushes.delete(writes);
      }
    })();
    void flushed.catch(() => {});
    return flushed;
  };

  return {
    docIds: workspaceId => [...(frames.get(workspaceId)?.keys() ?? [])],
    docFrames: (workspaceId, docId) =>
      frames.get(workspaceId)?.get(docId) ?? [],
    blobIds: workspaceId => [...(initialBlobs.get(workspaceId)?.keys() ?? [])],
    blobBytes: (workspaceId, blobId) =>
      initialBlobs.get(workspaceId)?.get(blobId),
    close() {
      for (const { storage } of slots.values()) storage.close();
    },
    releaseInitialFrames() {
      frames.clear();
      initialBlobs.clear();
    },
    registerWorkspace(workspaceId) {
      if (typeof workspaceId === 'string' && workspaceId) {
        explicitlyRegistered.add(workspaceId);
      }
    },
    deleteWorkspace(workspaceId) {
      if (typeof workspaceId !== 'string' || !workspaceId) return;
      explicitlyRegistered.delete(workspaceId);
      const slot = slots.get(workspaceId);
      if (slot) {
        slots.delete(workspaceId);
        slot.deleted = true;
        ready.delete(slot);
        slot.ops.length = 0;
        slot.blobs.clear();
        slot.pending.length = 0;
        slot.storage.close();
        slot.cancelOpen?.();
        slot.cancelOpen = undefined;
      }
      frames.delete(workspaceId);
      initialBlobs.delete(workspaceId);
      finishSeed(workspaceId);
      try {
        env.localStorage?.removeItem(`affine.desktop.tabs.${workspaceId}`);
        env.localStorage?.removeItem(
          `affine.desktop.explorerPrefs.${workspaceId}`
        );
      } catch {
        // Ignore unavailable localStorage when clearing deleted workspace state.
      }
      const dbName = localStoreName(workspaceId);
      const deleteDb = () => {
        try {
          // IndexedDB queues the next open for this name after this request.
          indexedDB.deleteDatabase?.(dbName);
        } catch {
          // Ignore IDB implementations without deleteDatabase.
        }
      };
      if (typeof search?.forgetStore !== 'function') {
        deleteDb();
        return;
      }
      const warnForget = error => {
        console.warn(
          'AFFiNE Desktop kept the search index of a workspace',
          error
        );
      };
      let forget;
      try {
        forget = Promise.resolve(search.forgetStore(dbName)).catch(warnForget);
      } catch (error) {
        warnForget(error);
        deleteDb();
        return;
      }
      const previous = pendingDeletes.get(workspaceId);
      const pending = (previous ? previous.then(() => forget) : forget).finally(
        () => {
          deleteDb();
          if (pendingDeletes.get(workspaceId) === pending) {
            pendingDeletes.delete(workspaceId);
          }
        }
      );
      pendingDeletes.set(workspaceId, pending);
      void pending;
    },
    putBlob(workspaceId, blobId, bytes) {
      queueBlob(workspaceId, { blobKey: blobId, data: bytes });
    },
    /**
     * Deletes one blob for good. The delete takes the place of the blob
     * changes queued before it and writes after the changes that started
     * before it, so a later `putBlob` of the same key writes after it.
     *
     * @param {string} workspaceId
     * @param {string} blobId
     */
    deleteBlob(workspaceId, blobId) {
      initialBlobs.get(workspaceId)?.delete(blobId);
      queueBlob(workspaceId, { blobKey: blobId, removed: true });
    },
    /**
     * Reads the frames of one document: the stored frames with the changes
     * that have not committed (`applyPending`).
     *
     * @param {string} workspaceId
     * @param {string} docId
     * @returns {Promise<Uint8Array[]>}
     */
    async loadDocFrames(workspaceId, docId) {
      const { stored, pending } = await readWithPending(workspaceId, storage =>
        storage.getDocsByIdsRaw([docId])
      );
      return applyPending(pending, docId, stored?.get(docId) ?? []);
    },
    /**
     * Reads the bytes of one blob: the newest uncommitted bytes, else the
     * stored bytes, else `null` for a missing or deleted blob.
     *
     * @param {string} workspaceId
     * @param {string} blobId
     * @returns {Promise<Uint8Array | null>}
     */
    async loadBlob(workspaceId, blobId) {
      const newest = slots
        .get(workspaceId)
        ?.pending.findLast(
          ({ op, committed }) =>
            !committed && 'blobKey' in op && op.blobKey === blobId
        );
      if (newest) return 'data' in newest.op ? newest.op.data : null;
      const { stored, pending } = await readWithPending(workspaceId, storage =>
        storage.getBlob(blobId)
      );
      const change = pending.findLast(
        ({ op, committed }) =>
          !committed && 'blobKey' in op && op.blobKey === blobId
      );
      if (change) return 'data' in change.op ? change.op.data : null;
      return stored?.data ?? null;
    },
    /**
     * Lists the documents of a workspace from stored keys, with the changes
     * that have not committed (`applyPending`). It reads no frames.
     *
     * @param {string} workspaceId
     * @returns {Promise<string[]>}
     */
    async listStoredDocIds(workspaceId) {
      const { stored, pending } = await readWithPending(workspaceId, storage =>
        storage.listDocIds()
      );
      const ids = new Set(stored);
      /** @type {Map<string, { present: boolean, replay: boolean }>} */
      const changes = new Map();
      for (const { op, committed } of pending) {
        if (!('docId' in op)) continue;
        let state = changes.get(op.docId);
        if (!state) {
          state = { present: ids.has(op.docId), replay: false };
          changes.set(op.docId, state);
        }
        // After an uncommitted deletion, replay later changes from empty.
        if (committed && !state.replay) continue;
        state.present = !('delete' in op);
        if ('delete' in op) state.replay = true;
      }
      for (const [docId, { present }] of changes) {
        if (present) ids.add(docId);
        else ids.delete(docId);
      }
      return [...ids];
    },
    retryBlobWrites() {
      void flush();
    },
    pushUpdate(workspaceId, docId, bin) {
      enqueue(workspaceId, { docId, bin });
    },
    deleteDoc(workspaceId, docId) {
      enqueue(workspaceId, { docId, delete: true });
    },
    setRoute(workspaceId, docId, tagId, collectionId) {
      if (!env.location || !env.history) return;
      const url = new URL(env.location.href);
      if (
        !docId ||
        url.searchParams.get('workspace') !== workspaceId ||
        url.searchParams.get('doc') !== docId
      ) {
        for (const key of ['mode', 'blockIds', 'elementIds']) {
          url.searchParams.delete(key);
        }
      }
      url.searchParams.set('workspace', workspaceId);
      for (const key of ['doc', 'tag', 'collection']) {
        url.searchParams.delete(key);
      }
      if (docId) url.searchParams.set('doc', docId);
      else if (tagId) url.searchParams.set('tag', tagId);
      else if (collectionId) url.searchParams.set('collection', collectionId);
      env.history.replaceState(env.history.state, '', url);
    },
    reportError(message) {
      console.error(
        'AFFiNE Desktop could not open the stored workspaces',
        message
      );
      markSeeded();
    },
    /**
     * Resolves when a write to each workspace that the store held no
     * document of has committed or the workspace has been deleted, or after
     * the first failed write.
     */
    seeded,
    setExpectedSeedWorkspaces(ids) {
      const keep = new Set(ids);
      for (const id of unseeded) {
        if (!keep.has(id)) unseeded.delete(id);
      }
      if (!unseeded.size) markSeeded();
    },
    /** The number of write transactions that committed. */
    committedWrites: () => committedWrites,
    /** Starts queued writes now and waits for writes queued during the flush. */
    flush,
  };
}

const DOC_MODE_KEY = 'affine:desktop:default-doc-mode';
const THEME_KEY = 'affine:desktop:theme-preference';

/** @param {string} workspaceId */
function localStoreName(workspaceId) {
  return formatIdbName({
    flavour: 'local',
    type: 'workspace',
    id: workspaceId,
  });
}

/**
 * The prefix of the workspace ID that the shell gives a cloud workspace
 * (`cloud_shell_workspace_id` in `affine-desktop`).
 */
const CLOUD_SHELL_ID_PREFIX = 'cloud-';
/** IndexedDB database holding persisted block search snapshots (`search-client.js`). */
const SEARCH_CACHE_DB = 'affine-search-cache';

/** Key of the display language that the Web Desktop shell stores. */
const LANGUAGE_KEY = 'affine.desktop.language';

/**
 * The display language that the shell will start with: the stored one, else `en`.
 *
 * @param {{ localStorage?: Storage }} env
 */
export function storedDesktopLanguage(env) {
  try {
    return env.localStorage?.getItem(LANGUAGE_KEY) || 'en';
  } catch {
    return 'en';
  }
}

/**
 * The block search of the desktop. It imports `search-client.js` at the
 * first search, so a page that never searches requests nothing for it. A
 * local workspace searches its local store, and a cloud workspace the
 * replica store that `cloud.js` opened for its shell workspace ID.
 *
 * @param {{ Worker?: typeof Worker, indexedDB?: IDBFactory, location?: { href: string } }} env
 * @param {{ script?: string, wasm?: string }} [assets] `workers.search` of the
 * desktop manifest.
 * @param {() => { flush: () => Promise<void>, committedWrites: () => number } | null} [localStore]
 * The local document store, which a search flushes first.
 */
export function createDesktopSearch(env, assets, localStore = () => null) {
  /** @type {Promise<ReturnType<import('./search-client.js').createSearchClient>> | undefined} */
  let client;
  /** @type {ReturnType<import('./search-client.js').createSearchClient> | undefined} */
  let loaded;
  const load = () =>
    (client ??= import('./search-client.js').then(
      ({ createSearchClient }) => {
        loaded = createSearchClient(env, assets);
        return loaded;
      },
      error => {
        client = undefined;
        loaded = undefined;
        throw error;
      }
    ));
  /**
   * The cloud replica store of each shell workspace ID, with the workspace ID
   * that the store holds and an optional pre-search flush hook.
   *
   * @typedef {{
   *   dbName: string,
   *   workspaceId: string,
   *   flush?: () => Promise<boolean | void>,
   *   committedWrites?: () => number,
   * }} ReplicaEntry
   * @type {Map<string, ReplicaEntry>}
   */
  const replicas = new Map();
  /** The committed writes at the last search of each store. */
  /** @type {Map<string, number>} */
  const searchedWrites = new Map();
  /**
   * @param {string} dbName
   * @param {string} workspaceId
   * @param {string} query
   * @param {{ flush?: () => Promise<boolean | void>, committedWrites?: () => number } | null} store
   * @param {boolean} trackMissingWrites
   * @param {() => boolean} [isCurrent]
   */
  const searchStore = async (
    dbName,
    workspaceId,
    query,
    store,
    trackMissingWrites,
    isCurrent
  ) => {
    const flushed = await store?.flush?.().catch(() => false);
    if (isCurrent && !isCurrent()) return null;
    let changed = false;
    if (typeof store?.committedWrites === 'function' || trackMissingWrites) {
      const writes = store?.committedWrites?.() ?? 0;
      changed = searchedWrites.get(dbName) !== writes;
      searchedWrites.set(dbName, writes);
    } else if (store?.flush) {
      changed = flushed === undefined ? true : Boolean(flushed);
    }
    const search = await load();
    if (isCurrent && !isCurrent()) return null;
    return search.searchBlocks(dbName, workspaceId, query, changed);
  };
  return {
    /**
     * Resolves the block hits, or `null` when the search failed or the
     * workspace has no store here, so Quick Search keeps its title results.
     * It never rejects.
     *
     * @param {string} shellId The workspace ID that the shell shows.
     * @param {string} query
     */
    searchBlocks: async (shellId, query) => {
      const replica = replicas.get(shellId);
      try {
        if (replica) {
          return await searchStore(
            replica.dbName,
            replica.workspaceId,
            query,
            replica,
            false,
            () => replicas.get(shellId) === replica
          );
        }
        // A cloud workspace without an open replica has no local store.
        if (shellId.startsWith(CLOUD_SHELL_ID_PREFIX)) return null;
        return await searchStore(
          localStoreName(shellId),
          shellId,
          query,
          localStore(),
          true
        );
      } catch {
        return null;
      }
    },
    /**
     * Searches of shell workspace `shellId` read the cloud replica store
     * `dbName` of workspace `workspaceId` from now on.
     *
     * @param {string} shellId
     * @param {string} workspaceId
     * @param {string} dbName
     * @param {(() => Promise<boolean | void>) | { flush?: () => Promise<boolean | void>, committedWrites?: () => number }} [replicaStore]
     */
    openReplica(shellId, workspaceId, dbName, replicaStore) {
      const hooks =
        typeof replicaStore === 'function'
          ? { flush: replicaStore }
          : replicaStore;
      replicas.set(shellId, {
        dbName,
        workspaceId,
        flush: hooks?.flush,
        committedWrites: hooks?.committedWrites,
      });
    },
    /**
     * @param {string} shellId
     * @param {string} dbName
     */
    closeReplica(shellId, dbName) {
      if (replicas.get(shellId)?.dbName !== dbName) return;
      replicas.delete(shellId);
      if (![...replicas.values()].some(replica => replica.dbName === dbName)) {
        searchedWrites.delete(dbName);
        if (loaded) {
          loaded.releaseStore(dbName);
        } else if (client) {
          void client.then(
            search => search.releaseStore(dbName),
            () => {}
          );
        }
      }
    },
    /**
     * Drops the search index of store `dbName` before the store is deleted.
     *
     * @param {string} dbName
     */
    async forgetStore(dbName) {
      searchedWrites.delete(dbName);
      if (loaded) {
        await loaded.forgetStore(dbName);
        return;
      }
      if (client) {
        const search = await client;
        await search.forgetStore(dbName);
        return;
      }
      const indexedDB = env?.indexedDB;
      if (!indexedDB) return;
      if (typeof indexedDB.databases === 'function') {
        const names = await indexedDB.databases();
        if (!names?.some(db => db?.name === SEARCH_CACHE_DB)) return;
      }
      const search = await load();
      await search.forgetStore(dbName);
    },
  };
}

function desktopHost(env, params, media, search) {
  const read = key => {
    try {
      return env.localStorage?.getItem(key);
    } catch {
      return null;
    }
  };
  const theme = read(THEME_KEY);
  const queryTheme = params.get('theme');
  const mode = params.get('mode');
  const ids = key => [
    ...new Set(
      params
        .getAll(key)
        .flatMap(value => value.split(','))
        .filter(Boolean)
    ),
  ];
  return {
    initialTagId: params.get('tag') || undefined,
    initialCollectionId: params.get('collection') || undefined,
    initialBlockIds: ids('blockIds'),
    initialElementIds: ids('elementIds'),
    initialDocMode: mode === 'page' || mode === 'edgeless' ? mode : undefined,
    defaultDocMode: read(DOC_MODE_KEY) === 'edgeless' ? 'edgeless' : 'page',
    themePreference: ['light', 'dark', 'system'].includes(theme)
      ? theme
      : queryTheme === 'light' || queryTheme === 'dark'
        ? queryTheme
        : 'system',
    savePreferences(mode, preference) {
      try {
        if (mode !== undefined) env.localStorage?.setItem(DOC_MODE_KEY, mode);
        if (preference !== undefined) {
          env.localStorage?.setItem(THEME_KEY, preference);
        }
      } catch {
        // The mounted desktop keeps its settings when browser storage is unavailable.
      }
    },
    onSplitClosed: () => clearDesktopSplit(env),
    searchBlocks: search?.searchBlocks,
    watchSystemTheme(callback) {
      media?.addEventListener('change', event => callback(event.matches));
    },
  };
}

export async function startDesktop(
  wasm,
  fontUrls = desktopFontUrls(),
  search,
  prefersDark,
  preview,
  openStoreWithEnv = openDesktopStore,
  locks = globalThis.navigator?.locks,
  env = globalThis,
  bootOptions
) {
  const loadLanguagePools = createLanguagePoolLoader({
    baseUrl: new URL(
      env.__AFFINE_I18N_POOLS__ ?? '/pkg/i18n/',
      env.location?.href ?? 'http://localhost/'
    ),
    fetchImpl:
      typeof env.fetch === 'function' ? env.fetch.bind(env) : undefined,
    missing: tag => wasm.web_desktop_missing_language_pools?.(tag) ?? [],
    install: (code, bytes) =>
      wasm.install_web_desktop_language_pool?.(code, bytes) ?? false,
  });
  // The shell calls this when the user picks a language whose texts it does not have yet.
  env.__affineLoadLanguagePools = code => {
    void loadLanguagePools(code).then(() =>
      wasm.refresh_web_desktop_language?.()
    );
  };
  // The editor plays and decodes audio attachments through this client.
  installAudioHostBridge(env, wasm);
  env.__affineIllustrationUrl = key =>
    resolveIllustrationAssetUrl(key, env.__AFFINE_ILLUSTRATION_ASSETS__, {
      assetBaseUrl: env.__AFFINE_ASSET_BASE_URL__ ?? null,
    });
  env.__affineFetchIllustration = (key, requestId) => {
    const url = env.__affineIllustrationUrl(key);
    let settled = false;
    const finish = (status, bytes) => {
      if (settled) return;
      settled = true;
      wasm.complete_web_desktop_illustration?.(key, requestId, status, bytes);
    };
    if (typeof env.fetch !== 'function') {
      queueMicrotask(() => finish(0, new Uint8Array()));
      return;
    }
    const timeoutMs =
      typeof env.__AFFINE_ILLUSTRATION_TIMEOUT_MS__ === 'number' &&
      env.__AFFINE_ILLUSTRATION_TIMEOUT_MS__ > 0
        ? env.__AFFINE_ILLUSTRATION_TIMEOUT_MS__
        : 15_000;
    const controller =
      typeof AbortController === 'function' ? new AbortController() : null;
    const timer = setTimeout(() => {
      controller?.abort();
      finish(0, new Uint8Array());
    }, timeoutMs);
    let request;
    try {
      request = env.fetch(url, {
        credentials: 'same-origin',
        ...(controller ? { signal: controller.signal } : {}),
      });
    } catch {
      clearTimeout(timer);
      queueMicrotask(() => finish(0, new Uint8Array()));
      return;
    }
    void Promise.resolve(request)
      .then(async response => {
        if (!response?.ok) {
          finish(response?.status ?? 0, new Uint8Array());
          return;
        }
        const buffer = await response.arrayBuffer();
        finish(response.status, new Uint8Array(buffer));
      })
      .catch(() => {
        finish(0, new Uint8Array());
      })
      .finally(() => {
        clearTimeout(timer);
      });
  };
  const fetchImpl =
    typeof env.fetch === 'function' ? env.fetch.bind(env) : globalThis.fetch;
  const tracker = bootOptions?.tracker ?? null;
  const wasmUrl =
    typeof bootOptions?.wasmUrl === 'string' && bootOptions.wasmUrl.length > 0
      ? bootOptions.wasmUrl
      : null;
  const wasmResourceId =
    typeof bootOptions?.wasmResourceId === 'string' &&
    bootOptions.wasmResourceId.length > 0
      ? bootOptions.wasmResourceId
      : wasmUrl
        ? `wasm:${wasmUrl}`
        : 'wasm:glue';
  const initWasm = async () => {
    if (wasmUrl && typeof fetchImpl === 'function') {
      const fetched = await fetchTrackedWasm(wasmUrl, {
        fetchImpl,
        tracker,
        expectedRawBytes: bootOptions?.wasmRawBytes ?? null,
        resourceId: wasmResourceId,
      });
      await wasm.default({ module_or_path: fetched.input });
      return;
    }
    tracker?.markIndeterminate(wasmResourceId);
    await wasm.default();
    tracker?.finish(wasmResourceId);
  };
  const loadFont = url =>
    tracker
      ? fetchTrackedFont(url, {
          fetchImpl,
          tracker,
          expectedRawBytes: lookupManifestRawBytes(
            bootOptions?.fontRawBytes,
            url
          ),
          resourceId: `font:${url}`,
        })
      : fetchFont(url);
  const [, fonts] = await Promise.all([
    initWasm().then(() => loadLanguagePools(storedDesktopLanguage(env))),
    Promise.all(fontUrls.map(loadFont)),
  ]);
  for (const bytes of fonts) {
    wasm.register_web_desktop_font(bytes);
    preview.registerFont(bytes);
  }
  const params = new URLSearchParams(search);
  const split = params.get('split');
  const assets = env.__AFFINE_WORKER_ASSETS__;
  /** @type {Awaited<ReturnType<typeof openDesktopStore>>} */
  let localStore = null;
  const blockSearch = createDesktopSearch(
    env,
    { script: assets?.searchScript, wasm: assets?.searchWasm },
    () => localStore
  );
  const { href, origin } = env.location ?? {};
  const media = env.matchMedia?.('(prefers-color-scheme: dark)');
  const transport = credentialsMode =>
    origin && typeof env.fetch === 'function'
      ? createWebHttpTransport({
          origin,
          fetchImpl: env.fetch.bind(env),
          document: credentialsMode === 'same-origin' ? env.document : null,
          credentialsMode,
        })
      : undefined;
  const mountShell = (store, publicUrl, onboardingZip) => {
    const route = publicUrl ? new URLSearchParams() : params;
    const args = [
      media?.matches ?? prefersDark,
      !publicUrl && (split === 'true' || split === '1'),
      route.get('workspace') || undefined,
      route.get('doc') || undefined,
      store ?? undefined,
      Date.now(),
      desktopHost(env, route, media, publicUrl ? undefined : blockSearch),
    ];
    if (wasm.mount_web_desktop_host) {
      return wasm.mount_web_desktop_host(
        ...args,
        transport('omit'),
        publicUrl,
        origin ?? '',
        publicUrl ? () => leavePublicView(env, wasm) : undefined,
        callback =>
          publicUrl
            ? env.addEventListener?.('online', callback)
            : watchSessionChecks(env, callback),
        publicUrl ? undefined : transport('same-origin'),
        publicUrl || !origin || typeof env.fetch !== 'function'
          ? undefined
          : createDesktopCloud(
              env,
              origin,
              locks,
              async () => {
                wasm.flush_web_desktop();
                await store?.flush();
              },
              blockSearch
            ),
        publicUrl ? undefined : onboardingZip
      );
    }
    return onboardingZip && !publicUrl
      ? wasm.wasm_desktop_main(...args, onboardingZip)
      : wasm.wasm_desktop_main(...args);
  };
  if (href && origin && wasm.is_web_desktop_public_url?.(href, origin)) {
    await mountShell(undefined, href);
    return null;
  }
  if (href && origin) {
    bootstrapOpenInApp(env, {
      ...resolveDesktopAppTarget(origin),
      fallbackLocalWorkspaceIds: wasm.web_desktop_workspace_ids?.() ?? [],
    });
  }
  installOnboardingZipHooks(env);

  // Tabs of one origin read the stores and seed the empty workspaces one at a
  // time: a tab holds the lock until its seed writes commit or a write fails.
  // Later tabs can read any seed that committed. Without
  // `navigator.locks`, two seeds merge to the content of one seed.
  const mount = async () => {
    const store = await openStoreWithEnv(
      wasm.web_desktop_workspace_ids(),
      env,
      blockSearch
    );
    localStore = store;
    let isFirstOpen = false;
    let returningWithoutRegistry = false;
    try {
      const hasRegistry = hasValidWorkspaceRegistry(env.localStorage);
      const firstOpenFlag = env.localStorage?.getItem?.('is-first-open');
      isFirstOpen = firstOpenFlag === null && !hasRegistry;
      returningWithoutRegistry = firstOpenFlag === 'false' && !hasRegistry;
    } catch {
      isFirstOpen = false;
      returningWithoutRegistry = false;
    }
    const needsOnboardingSeed =
      isFirstOpen &&
      typeof store?.docIds === 'function' &&
      store.docIds('ws-affine-desktop').length === 0;
    const onboardingZip = needsOnboardingSeed
      ? await fetchOnboardingZip(env)
      : null;
    if (
      onboardingZip ||
      returningWithoutRegistry ||
      (isFirstOpen && !needsOnboardingSeed)
    ) {
      store?.setExpectedSeedWorkspaces?.(['ws-affine-desktop']);
    }
    let mounted;
    try {
      mounted = mountShell(store, undefined, onboardingZip ?? undefined);
    } finally {
      store?.releaseInitialFrames?.();
    }
    try {
      await mounted;
    } catch (error) {
      store?.close?.();
      throw error;
    }
    installDesktopExternalDrop(wasm, preview, env);
    await store?.seeded;
    if (isFirstOpen) {
      try {
        env.localStorage?.setItem?.('is-first-open', 'false');
      } catch {
        // Storage may be unavailable.
      }
    }
    return store;
  };
  return typeof locks?.request === 'function'
    ? locks.request(DESKTOP_START_LOCK, mount)
    : mount();
}

const DEFAULT_ONBOARDING_ZIP_URL = '/assets/onboarding/onboarding.zip';
/** @type {WeakMap<object, { promise: Promise<Uint8Array | null> | null, bytes: Uint8Array | null }>} */
const onboardingZipCache = new WeakMap();

function onboardingCacheEntry(env) {
  const key = env && typeof env === 'object' ? env : globalThis;
  let entry = onboardingZipCache.get(key);
  if (!entry) {
    entry = { promise: null, bytes: null };
    onboardingZipCache.set(key, entry);
  }
  return entry;
}

/**
 * Returns `true` when `storage` contains a valid non-empty desktop workspace registry.
 *
 * @param {Pick<Storage, 'getItem'> | null | undefined} storage
 */
export function hasValidWorkspaceRegistry(storage) {
  try {
    const raw = storage?.getItem?.('affine.desktop.workspaceRegistry');
    if (!raw) return false;
    const entries = JSON.parse(raw);
    return (
      Array.isArray(entries) &&
      entries.some(
        entry =>
          entry &&
          typeof entry === 'object' &&
          typeof entry.id === 'string' &&
          entry.id.length > 0
      )
    );
  } catch {
    return false;
  }
}

/**
 * Fetch `onboarding.zip` once per environment and keep its bytes in memory.
 * Returns `null` when offline, when `fetch` is unavailable, or if the download fails.
 *
 * @param {{
 *   __AFFINE_ONBOARDING_ZIP__?: string,
 *   navigator?: { onLine?: boolean },
 *   fetch?: typeof fetch,
 * }} [env]
 * @returns {Promise<Uint8Array | null>}
 */
export function fetchOnboardingZip(env = globalThis) {
  const entry = onboardingCacheEntry(env);
  if (entry.bytes) return Promise.resolve(entry.bytes);
  if (entry.promise) return entry.promise;
  if (env?.navigator?.onLine === false || typeof env?.fetch !== 'function') {
    return Promise.resolve(null);
  }
  const url =
    typeof env?.__AFFINE_ONBOARDING_ZIP__ === 'string' &&
    env.__AFFINE_ONBOARDING_ZIP__
      ? env.__AFFINE_ONBOARDING_ZIP__
      : DEFAULT_ONBOARDING_ZIP_URL;
  entry.promise = Promise.resolve()
    .then(() => env.fetch(url, { credentials: 'omit' }))
    .then(async response => {
      if (!response?.ok) {
        throw new Error(`HTTP ${response?.status ?? 'error'}`);
      }
      const bytes = new Uint8Array(await response.arrayBuffer());
      if (bytes.byteLength === 0) {
        throw new Error('empty onboarding archive');
      }
      entry.bytes = bytes;
      return bytes;
    })
    .catch(error => {
      entry.promise = null;
      console.warn('AFFiNE onboarding.zip fetch skipped:', error);
      return null;
    });
  return entry.promise;
}

function installOnboardingZipHooks(env) {
  if (!env || typeof env !== 'object') return;
  try {
    env.__affinePrewarmOnboardingZip = () => {
      void fetchOnboardingZip(env);
    };
    env.__affineCachedOnboardingZip = () =>
      onboardingCacheEntry(env).bytes ?? undefined;
  } catch {
    // Non-extensible test env objects can skip global hook installation.
  }
}

function leavePublicView(env, wasm) {
  const { href, origin } = env.location;
  const navigation = env.navigation;
  const previous = navigation
    ? navigation.entries()[navigation.currentEntry.index - 1]?.url
    : env.document?.referrer;
  if (previous && env.history.length > 1) {
    const url = new URL(previous);
    if (
      url.origin === origin &&
      url.href !== href &&
      !wasm.is_web_desktop_public_url(url.href, origin)
    ) {
      env.history.back();
      return;
    }
  }
  env.location.replace(new URL('/desktop/', href).href);
}

/** Time after which a page that comes back asks the server for its session again. */
export const SESSION_CHECK_INTERVAL_MS = 60 * 60 * 1000;

/**
 * Asks for a check of the cookie session when the network comes back, and when the page
 * becomes visible at least `SESSION_CHECK_INTERVAL_MS` after the last check. The start of the
 * shell is the first check. A page that is offline asks for nothing.
 *
 * @param {{
 *   addEventListener?: (type: string, listener: () => void) => void,
 *   document?: { visibilityState?: string, addEventListener?: (type: string, listener: () => void) => void },
 *   navigator?: { onLine?: boolean },
 * }} env
 * @param {() => void} check
 * @param {() => number} [now]
 */
export function watchSessionChecks(env, check, now = Date.now) {
  let checkedAt = now();
  const run = () => {
    if (env.navigator?.onLine === false) return;
    checkedAt = now();
    check();
  };
  env.addEventListener?.('online', run);
  env.document?.addEventListener?.('visibilitychange', () => {
    if (
      env.document?.visibilityState === 'visible' &&
      now() - checkedAt >= SESSION_CHECK_INTERVAL_MS
    ) {
      run();
    }
  });
}

/** Removes a closed split from the current URL without adding a history entry. */
export function clearDesktopSplit(env) {
  const url = new URL(env.location.href);
  if (!url.searchParams.has('split')) return;
  url.searchParams.delete('split');
  env.history.replaceState(env.history.state, '', url);
}

/** Name of the Web Locks API lock that desktop startup holds. */
export const DESKTOP_START_LOCK = 'affine-desktop:start';

/**
 * Writes every queued change of the desktop to IndexedDB before the page is
 * hidden or unloaded.
 *
 * @param {{ flush_web_desktop: () => void }} wasm
 * @param {{ flush: () => Promise<void> } | null} store
 * @param {Window} win
 */
export function flushDesktopOnHide(wasm, store, win) {
  if (!store) return;
  const flush = () => {
    wasm.flush_web_desktop();
    void store.flush();
  };
  win.addEventListener('pagehide', flush);
  win.addEventListener('beforeunload', flush);
  win.document.addEventListener('visibilitychange', () => {
    if (win.document.visibilityState === 'hidden') flush();
  });
}

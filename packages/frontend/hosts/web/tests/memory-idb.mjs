// In-memory IndexedDB, BroadcastChannel, and Web Storage doubles shared by the
// Node tests of `src/idb-storage.js` and `desktop/start.js`.

if (!globalThis.IDBKeyRange) {
  globalThis.IDBKeyRange = {
    bound: (lower, upper, lowerOpen = false, upperOpen = false) => ({
      lower,
      upper,
      lowerOpen,
      upperOpen,
    }),
  };
}

/**
 * Deterministic key serialization matching IndexedDB scalar, Date, and compound
 * array keys for our W3C-semantics in-memory IDBFactory test harness.
 */
function serializeKey(key) {
  if (key instanceof Date) {
    return `D:${key.getTime()}`;
  }
  if (Array.isArray(key)) {
    return `A:[${key.map(serializeKey).join(',')}]`;
  }
  if (key instanceof ArrayBuffer) {
    return `B:${Buffer.from(key).toString('hex')}`;
  }
  return `${typeof key}:${String(key)}`;
}

function extractKey(value, keyPath) {
  if (Array.isArray(keyPath)) {
    return keyPath.map(part => value[part]);
  }
  return value[keyPath];
}

// W3C IndexedDB key type order: number (0) < Date (1) < string (2) < Array (3).
function keyTypeRank(v) {
  if (typeof v === 'number') return 0;
  if (v instanceof Date) return 1;
  if (typeof v === 'string') return 2;
  if (Array.isArray(v)) return 3;
  return 4;
}

function cmpVal(a, b) {
  const ra = keyTypeRank(a);
  const rb = keyTypeRank(b);
  if (ra !== rb) return ra - rb;
  if (ra === 0) return a < b ? -1 : a > b ? 1 : 0;
  if (ra === 1) {
    const ta = a.getTime();
    const tb = b.getTime();
    return ta < tb ? -1 : ta > tb ? 1 : 0;
  }
  if (ra === 2) return a < b ? -1 : a > b ? 1 : 0;
  if (ra === 3) {
    const len = Math.min(a.length, b.length);
    for (let i = 0; i < len; i += 1) {
      const d = cmpVal(a[i], b[i]);
      if (d !== 0) return d;
    }
    return a.length - b.length;
  }
  return 0;
}

function matchesRange(key, range) {
  if (!range) return true;
  if (range.lower !== undefined) {
    const c = cmpVal(key, range.lower);
    if (range.lowerOpen ? c <= 0 : c < 0) return false;
  }
  if (range.upper !== undefined) {
    const c = cmpVal(key, range.upper);
    if (range.upperOpen ? c >= 0 : c > 0) return false;
  }
  return true;
}

function isKeyRange(key) {
  return (
    key !== null &&
    typeof key === 'object' &&
    !Array.isArray(key) &&
    !(key instanceof Date) &&
    !(key instanceof ArrayBuffer)
  );
}

export function createMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    get length() {
      return map.size;
    },
    key: index => [...map.keys()][index] ?? null,
    getItem: key => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => {
      map.set(key, String(value));
    },
    removeItem: key => {
      map.delete(key);
    },
  };
}

export function createBroadcastBus() {
  /** @type {Map<string, Set<{ listeners: Set<Function>, closed: boolean }>>} */
  const channels = new Map();

  class MemoryBroadcastChannel {
    constructor(name) {
      this.name = name;
      this.listeners = new Set();
      this.closed = false;
      if (!channels.has(name)) {
        channels.set(name, new Set());
      }
      channels.get(name).add(this);
    }

    addEventListener(type, fn) {
      if (type === 'message') {
        this.listeners.add(fn);
      }
    }

    removeEventListener(type, fn) {
      if (type === 'message') {
        this.listeners.delete(fn);
      }
    }

    postMessage(data) {
      if (this.closed) {
        return;
      }
      const peers = channels.get(this.name);
      if (!peers) {
        return;
      }
      for (const peer of peers) {
        if (peer === this || peer.closed) {
          continue;
        }
        const event = { data };
        for (const fn of peer.listeners) {
          fn(event);
        }
      }
    }

    close() {
      this.closed = true;
      channels.get(this.name)?.delete(this);
    }
  }

  return MemoryBroadcastChannel;
}

/**
 * In-memory W3C IDBFactory supporting versioned upgrades, compound keyPaths,
 * indexes, `oncomplete`/`onerror`/`onabort` transaction lifecycle, rollback on
 * abort, and deterministic fault injection.
 */
export function createMemoryIdbFactory() {
  /** @type {Map<string, { name: string, version: number, stores: Map<string, { name: string, keyPath: any, autoIncrement: boolean, nextId: number, records: Map<string, { key: any, value: any }>, indexes: Map<string, { name: string, keyPath: any, unique: boolean }> }> }>} */
  const dbs = new Map();
  let databasesCalls = 0;
  let nextTxFailure = null;

  function cloneRecordMap(map) {
    return new Map(
      [...map.entries()].map(([k, v]) => [
        k,
        { key: structuredClone(v.key), value: structuredClone(v.value) },
      ])
    );
  }

  function makeRequest(executor, onSettled, gate = null) {
    const req = {
      result: undefined,
      error: null,
      onsuccess: null,
      onerror: null,
    };
    const run = () => {
      try {
        req.result = executor();
        req.onsuccess?.({ target: req });
        onSettled?.(null);
      } catch (err) {
        req.error = err;
        req.onerror?.({ target: req });
        onSettled?.(err);
      }
    };
    if (gate) {
      gate.then(() => queueMicrotask(run));
    } else {
      queueMicrotask(run);
    }
    return req;
  }

  function wrapDb(meta) {
    const listeners = new Map();

    const dbApi = {
      get name() {
        return meta.name;
      },
      get version() {
        return meta.version;
      },
      get objectStoreNames() {
        const names = [...meta.stores.keys()];
        return {
          length: names.length,
          contains: name => meta.stores.has(name),
          [Symbol.iterator]: () => names[Symbol.iterator](),
        };
      },
      createObjectStore(name, opts = {}) {
        const storeMeta = {
          name,
          keyPath: opts.keyPath ?? null,
          autoIncrement: Boolean(opts.autoIncrement),
          nextId: 1,
          records: new Map(),
          indexes: new Map(),
        };
        meta.stores.set(name, storeMeta);
        return {
          createIndex(indexName, keyPath, indexOpts = {}) {
            storeMeta.indexes.set(indexName, {
              name: indexName,
              keyPath,
              unique: Boolean(indexOpts.unique),
            });
            return { name: indexName, keyPath };
          },
        };
      },
      transaction(storeNames, mode = 'readonly') {
        const names = Array.isArray(storeNames) ? storeNames : [storeNames];
        for (const name of names) {
          if (!meta.stores.has(name)) {
            throw new Error(`Missing objectStore ${name}`);
          }
        }
        const snapshots = new Map();
        let snapshotsCaptured = false;
        let finished = false;
        let pendingOps = 0;
        let commitRequested = false;
        let releaseRw = null;
        let rwGate = null;
        if (mode === 'readwrite') {
          const prevRw = meta.rwQueue || Promise.resolve();
          meta.rwQueue = new Promise(resolve => {
            releaseRw = resolve;
          });
          rwGate = prevRw.then(() => {
            if (!snapshotsCaptured && !finished) {
              snapshotsCaptured = true;
              for (const name of names) {
                snapshots.set(
                  name,
                  cloneRecordMap(meta.stores.get(name).records)
                );
              }
            }
          });
        }

        const tx = {
          mode,
          error: null,
          oncomplete: null,
          onerror: null,
          onabort: null,
          abort(err) {
            if (finished) {
              return;
            }
            finished = true;
            if (mode === 'readwrite' && snapshotsCaptured) {
              for (const [name, snap] of snapshots.entries()) {
                meta.stores.get(name).records = snap;
              }
            }
            tx.error = err || new Error('Transaction aborted');
            queueMicrotask(() => {
              releaseRw?.();
              tx.onabort?.({ target: tx });
            });
          },
          commit() {
            commitRequested = true;
            maybeComplete();
          },
          objectStore(storeName) {
            if (!names.includes(storeName)) {
              throw new Error(`Store ${storeName} not in transaction scope`);
            }
            const storeMeta = meta.stores.get(storeName);

            const track = executor => {
              pendingOps += 1;
              return makeRequest(
                () => {
                  if (finished) {
                    throw new Error('Transaction already finished');
                  }
                  if (mode === 'readwrite' && nextTxFailure) {
                    const err = nextTxFailure;
                    nextTxFailure = null;
                    tx.abort(err);
                    throw err;
                  }
                  return executor();
                },
                err => {
                  pendingOps -= 1;
                  if (err) {
                    if (!finished) {
                      tx.abort(err);
                    }
                  } else {
                    maybeComplete();
                  }
                },
                rwGate
              );
            };

            const makeKeyCursor = (rows, range, direction = 'next') => {
              const req = {
                result: null,
                error: null,
                onsuccess: null,
                onerror: null,
              };
              pendingOps += 1;
              /** @type {unknown[]} */
              let keys = [];
              let idx = 0;
              const settle = () => {
                pendingOps -= 1;
                maybeComplete();
              };
              const step = () => {
                if (finished) {
                  pendingOps -= 1;
                  return;
                }
                if (idx < keys.length) {
                  const row = keys[idx];
                  idx += 1;
                  let continued = false;
                  req.result = {
                    ...row,
                    key: structuredClone(row.key),
                    primaryKey: structuredClone(row.primaryKey),
                    continue: next => {
                      continued = true;
                      if (next !== undefined) {
                        while (
                          idx < keys.length &&
                          (direction.startsWith('prev')
                            ? cmpVal(keys[idx].key, next) > 0
                            : cmpVal(keys[idx].key, next) < 0)
                        ) {
                          idx += 1;
                        }
                      }
                      queueMicrotask(step);
                    },
                  };
                  req.onsuccess?.({ target: req });
                  if (!continued) settle();
                } else {
                  req.result = null;
                  req.onsuccess?.({ target: req });
                  settle();
                }
              };
              const start = () => {
                keys = rows()
                  .filter(
                    ({ key }) =>
                      range == null ||
                      (isKeyRange(range)
                        ? matchesRange(key, range)
                        : cmpVal(key, range) === 0)
                  )
                  .sort(
                    (a, b) =>
                      cmpVal(a.key, b.key) || cmpVal(a.primaryKey, b.primaryKey)
                  );
                if (direction.endsWith('unique')) {
                  keys = keys.filter(
                    (row, i) => !i || cmpVal(row.key, keys[i - 1].key)
                  );
                }
                if (direction.startsWith('prev')) keys.reverse();
                queueMicrotask(step);
              };
              if (rwGate) {
                rwGate.then(start);
              } else {
                start();
              }
              return req;
            };
            return {
              get: key =>
                track(() => {
                  const record = storeMeta.records.get(serializeKey(key));
                  return record ? structuredClone(record.value) : undefined;
                }),
              getAll: query =>
                track(() => {
                  const all = [...storeMeta.records.values()];
                  if (query == null) {
                    return all.map(record => structuredClone(record.value));
                  }
                  const matches = isKeyRange(query)
                    ? record => matchesRange(record.key, query)
                    : record => cmpVal(record.key, query) === 0;
                  return all
                    .filter(matches)
                    .sort((a, b) => cmpVal(a.key, b.key))
                    .map(record => structuredClone(record.value));
                }),
              getAllKeys: () =>
                track(() =>
                  [...storeMeta.records.values()].map(r =>
                    structuredClone(r.key)
                  )
                ),
              add: (value, explicitKey) => {
                const storedValue = structuredClone(value);
                const clonedKey =
                  explicitKey !== undefined
                    ? structuredClone(explicitKey)
                    : undefined;
                return track(() => {
                  if (mode !== 'readwrite') {
                    throw new Error('ReadOnlyError');
                  }
                  const key =
                    clonedKey !== undefined
                      ? clonedKey
                      : storeMeta.keyPath
                        ? structuredClone(
                            extractKey(storedValue, storeMeta.keyPath)
                          )
                        : storeMeta.nextId++;
                  const sk = serializeKey(key);
                  if (storeMeta.records.has(sk)) {
                    throw new Error(`ConstraintError: duplicate key ${sk}`);
                  }
                  storeMeta.records.set(sk, { key, value: storedValue });
                  return structuredClone(key);
                });
              },
              put: (value, explicitKey) => {
                const storedValue = structuredClone(value);
                const clonedKey =
                  explicitKey !== undefined
                    ? structuredClone(explicitKey)
                    : undefined;
                return track(() => {
                  if (mode !== 'readwrite') {
                    throw new Error('ReadOnlyError');
                  }
                  const key =
                    clonedKey !== undefined
                      ? clonedKey
                      : storeMeta.keyPath
                        ? structuredClone(
                            extractKey(storedValue, storeMeta.keyPath)
                          )
                        : storeMeta.nextId++;
                  const sk = serializeKey(key);
                  storeMeta.records.set(sk, { key, value: storedValue });
                  return structuredClone(key);
                });
              },
              delete: key =>
                track(() => {
                  if (mode !== 'readwrite') {
                    throw new Error('ReadOnlyError');
                  }
                  if (!isKeyRange(key)) {
                    storeMeta.records.delete(serializeKey(key));
                    return;
                  }
                  for (const [sk, record] of storeMeta.records) {
                    if (matchesRange(record.key, key)) {
                      storeMeta.records.delete(sk);
                    }
                  }
                }),
              openKeyCursor: (range, direction) =>
                makeKeyCursor(
                  () =>
                    [...storeMeta.records.values()].map(({ key }) => ({
                      key,
                      primaryKey: key,
                    })),
                  range,
                  direction
                ),
              index(indexName) {
                const idx = storeMeta.indexes.get(indexName);
                if (!idx) {
                  throw new Error(`Missing index ${indexName} on ${storeName}`);
                }
                return {
                  openKeyCursor: (range, direction) =>
                    makeKeyCursor(
                      () =>
                        [...storeMeta.records.values()].map(
                          ({ key, value }) => ({
                            key: extractKey(value, idx.keyPath),
                            primaryKey: key,
                          })
                        ),
                      range,
                      direction
                    ),
                  getAll: queryKey =>
                    track(() => {
                      const target = serializeKey(queryKey);
                      const out = [];
                      for (const { value } of storeMeta.records.values()) {
                        const actual = extractKey(value, idx.keyPath);
                        if (serializeKey(actual) === target) {
                          out.push(structuredClone(value));
                        }
                      }
                      return out;
                    }),
                };
              },
            };
          },
        };

        function maybeComplete() {
          if (finished || pendingOps > 0) {
            return;
          }
          if (commitRequested || mode === 'readonly') {
            finished = true;
            queueMicrotask(() => {
              releaseRw?.();
              tx.oncomplete?.({ target: tx });
            });
          }
        }

        // Readonly transactions auto-complete once all microtask ops drain.
        if (mode === 'readonly') {
          queueMicrotask(() => maybeComplete());
        }

        return tx;
      },
      addEventListener(type, fn) {
        listeners.set(type, fn);
      },
      removeEventListener(type) {
        listeners.delete(type);
      },
      close() {},
    };

    return dbApi;
  }

  return {
    open(name, version = 1) {
      const req = {
        result: null,
        error: null,
        transaction: null,
        onupgradeneeded: null,
        onsuccess: null,
        onerror: null,
        onblocked: null,
      };
      queueMicrotask(() => {
        let meta = dbs.get(name);
        const existed = Boolean(meta);
        const oldVersion = meta ? meta.version : 0;
        if (!meta) {
          meta = { name, version, stores: new Map() };
          dbs.set(name, meta);
        } else if (version > meta.version) {
          meta.version = version;
        }
        const db = wrapDb(meta);
        req.result = db;
        let upgradeAborted = false;
        req.transaction = {
          abort() {
            upgradeAborted = true;
            if (!existed) {
              dbs.delete(name);
            } else {
              meta.version = oldVersion;
            }
          },
        };
        if (oldVersion < version) {
          req.onupgradeneeded?.({
            target: req,
            oldVersion,
            newVersion: version,
          });
        }
        req.transaction = null;
        if (upgradeAborted) {
          req.error = new Error('Upgrade transaction aborted');
          req.onerror?.({ target: req });
          return;
        }
        req.onsuccess?.({ target: req });
      });
      return req;
    },
    async databases() {
      databasesCalls += 1;
      return [...dbs.values()].map(d => ({ name: d.name, version: d.version }));
    },
    getMeta: name => dbs.get(name),
    getDatabasesCallCount: () => databasesCalls,
    failNextWriteTransaction(err) {
      nextTxFailure = err;
    },
  };
}

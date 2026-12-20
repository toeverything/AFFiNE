import type { Handler, Hook } from './plugin';

// nbstore may be in a SharedWorker. Never transfer callbacks or a live Y.Doc.
type Request = {
  workspace: string;
  docId: string;
  blockId: string;
  blobId?: string;
};
type Block = {
  get(field: 'blockId' | 'blob'): string | string[] | undefined;
  insert(field: 'content', value: string): void;
};
type Contribution = { blockId: string; provider: string; text: string };
type Batch = {
  key: string;
  timestamp: number;
  waiting: Set<string>;
  unfinished: Set<string>;
  results: Map<string, Contribution>;
  ready: PromiseWithResolvers<void>;
  expiry?: ReturnType<typeof setTimeout>;
  queued: boolean;
};
const lateReplyWindowMs = 10_000;
const scalar = (value: string | string[] | undefined) =>
  Array.isArray(value) ? value[0] : value;
const name = 'affine-ext:index:3';
const uniqueId = () =>
  globalThis.crypto?.randomUUID?.() ?? String(Math.random());

export function listen(
  workspace: () => string | undefined,
  providers: () => Hook<Handler>[]
) {
  if (typeof BroadcastChannel === 'undefined') {
    return () => {};
  }
  const channel = new BroadcastChannel(name);
  const renderer = uniqueId();
  let revision = 0;
  let suspended = false;
  let bound: string | undefined;
  function publish() {
    if (bound) {
      channel.postMessage({ workspace: bound, renderer, revision });
    }
  }
  function disconnect() {
    if (bound) {
      channel.postMessage({ workspace: bound, renderer, revision: null });
      bound = undefined;
    }
  }
  function announce() {
    if (suspended) {
      return;
    }
    const next = providers().length ? workspace() : undefined;
    if (next !== bound) {
      disconnect();
      bound = next;
    }
    revision++;
    publish();
  }
  announce();
  // React cleanup is not guaranteed on navigation. A shared worker may
  // outlive this page, including while it sits in the back-forward cache.
  const suspend = () => {
    suspended = true;
    disconnect();
  };
  const resume = (event: PageTransitionEvent) => {
    if (event.persisted) {
      suspended = false;
      announce();
    }
  };
  globalThis.addEventListener?.('pagehide', suspend);
  globalThis.addEventListener?.('pageshow', resume);
  channel.onmessage = async ({ data }) => {
    if (!bound || data?.workspace !== bound) {
      return;
    }
    if (data.probe) {
      publish();
      return;
    }
    if (!Array.isArray(data.requests)) {
      return;
    }
    const started = revision;
    const requests: Request[] = data.requests;
    const results: Contribution[] = [];
    // The same plugin can register several providers in each window.
    const counts = new Map<string, number>();
    const callbacks = providers().map(({ owner, fn }) => {
      const { id } = owner.manifest;
      const index = counts.get(id) ?? 0;
      counts.set(id, index + 1);
      return { provider: `${id}:${index}`, fn };
    });
    // Send a partial reply on the first deadline, then batch late text even
    // if another callback never settles. Never run a provider again to fetch
    // a result we already have.
    let timer: ReturnType<typeof setTimeout> | undefined;
    function send(complete: boolean) {
      clearTimeout(timer);
      timer = undefined;
      if (bound === data.workspace && revision === started) {
        channel.postMessage({
          workspace: bound,
          renderer,
          key: data.key,
          docId: data.docId,
          results: results.splice(0),
          complete,
        });
      }
    }
    const flush = () => send(false);
    timer = setTimeout(flush, 60);
    await Promise.allSettled(
      requests.flatMap(request =>
        callbacks.map(async ({ provider, fn }) => {
          const text = await fn({ ...request });
          if (typeof text === 'string' && text) {
            results.push({
              blockId: request.blockId,
              provider,
              text: text.slice(0, 100000),
            });
            timer ??= setTimeout(flush, 60);
          }
        })
      )
    );
    send(true);
  };
  return Object.assign(
    () => {
      globalThis.removeEventListener?.('pagehide', suspend);
      globalThis.removeEventListener?.('pageshow', resume);
      suspend();
      channel.close();
    },
    { announce }
  );
}

export function createPluginIndex(
  workspace: string,
  schedule: (docId?: string) => void
) {
  if (
    typeof BroadcastChannel === 'undefined' ||
    typeof indexedDB === 'undefined'
  ) {
    return;
  }
  const channel = new BroadcastChannel(name);
  const renderers = new Map<string, number>();
  const pending = new Map<string, Batch>();
  const indexed = new Set<string>();
  let generation = 0;
  let retry: ReturnType<typeof setTimeout> | undefined;
  const probe = () => channel.postMessage({ workspace, probe: true });

  function forget(docId: string) {
    const batch = pending.get(docId);
    clearTimeout(batch?.expiry);
    batch?.ready.resolve();
    pending.delete(docId);
    indexed.delete(docId);
  }

  function reset(keep?: Batch) {
    for (const id of pending.keys()) {
      if (pending.get(id) !== keep) {
        forget(id);
      }
    }
    indexed.clear();
  }

  function invalidate(keep?: Batch) {
    generation++;
    reset(keep);
    schedule();
  }

  function finish(docId: string, batch: Batch) {
    if (batch.queued || batch.unfinished.size) {
      return;
    }
    clearTimeout(batch.expiry);
    pending.delete(docId);
    if (retry === undefined) {
      indexed.add(docId);
    }
  }

  channel.onmessage = ({ data }) => {
    if (data?.workspace !== workspace || typeof data.renderer !== 'string') {
      return;
    }
    const { renderer, revision, key, docId, results, complete } = data;
    if (Array.isArray(results)) {
      const batch = pending.get(docId);
      if (!batch || batch.key !== key || !batch.unfinished.has(renderer)) {
        return;
      }
      const late = !batch.waiting.size;
      const previousSize = batch.results.size;
      batch.waiting.delete(renderer);
      if (complete) {
        batch.unfinished.delete(renderer);
      }
      for (const { blockId, provider, text } of results) {
        if (typeof text === 'string' && text) {
          batch.results.set(JSON.stringify([blockId, provider, text]), {
            blockId,
            provider,
            text,
          });
        }
      }
      if (late) {
        if (!batch.queued && batch.results.size !== previousSize) {
          batch.queued = true;
          schedule(docId);
        }
        finish(docId, batch);
      } else if (!batch.waiting.size) {
        batch.ready.resolve();
      }
      return;
    }
    if (revision === null) {
      if (!renderers.delete(renderer)) {
        return;
      }
    } else if (typeof revision === 'number') {
      if (renderers.get(renderer) === revision) {
        return;
      }
      renderers.set(renderer, revision);
    } else {
      return;
    }
    invalidate();
  };
  // The renderer can start before the worker, or vice versa.
  probe();

  async function collect(docId: string, timestamp: number, blocks: Block[]) {
    const batch: Batch = {
      key: uniqueId(),
      timestamp,
      waiting: new Set(renderers.keys()),
      unfinished: new Set(renderers.keys()),
      results: new Map(),
      ready: Promise.withResolvers<void>(),
      queued: false,
    };
    pending.set(docId, batch);
    const requests = blocks.map(b => ({
      workspace,
      docId,
      blockId: scalar(b.get('blockId')),
      blobId: scalar(b.get('blob')),
    }));
    const timer = setTimeout(batch.ready.resolve, 2500);
    channel.postMessage({ workspace, docId, requests, key: batch.key });
    await batch.ready.promise;
    clearTimeout(timer);
    if (pending.get(docId) === batch && batch.waiting.size) {
      // Probe once for recovery instead of blocking every subsequent
      // document on a window that didn't even send a partial reply.
      for (const renderer of batch.waiting) {
        renderers.delete(renderer);
        batch.unfinished.delete(renderer);
      }
      batch.waiting.clear();
      clearTimeout(retry);
      retry = setTimeout(() => {
        retry = undefined;
        probe();
      }, 1000);
      // Silence is a disconnect even if the probe never gets an answer.
      // Only this batch is known to contain no text from the evicted peers.
      invalidate(batch);
    }
    return batch;
  }

  async function enrich(docId: string, blocks: Block[], timestamp: number) {
    let batch = pending.get(docId);
    if (batch && batch.timestamp !== timestamp) {
      forget(docId);
      batch = undefined;
    }
    if (!batch && blocks.length && renderers.size) {
      batch = await collect(docId, timestamp, blocks);
      if (pending.get(docId) !== batch) {
        return { complete: false, enriched: false };
      }
    }
    let enriched = false;
    if (batch) {
      // Re-crawling can return blocks in a different order. Apply the
      // accumulated replies only to their original block IDs.
      const byId = new Map(
        blocks.map(block => [scalar(block.get('blockId')), block])
      );
      for (const { blockId, text } of batch.results.values()) {
        const block = byId.get(blockId);
        if (block) {
          block.insert('content', text);
          enriched = true;
        }
      }
      batch.queued = false;
      // An interrupted window or a provider that never settles must not pin
      // a copy of every document's text for the lifetime of the worker.
      if (batch.unfinished.size && batch.expiry === undefined) {
        const current = batch;
        batch.expiry = setTimeout(() => {
          current.unfinished.clear();
          finish(docId, current);
        }, lateReplyWindowMs);
      }
      finish(docId, batch);
    }
    const complete = retry === undefined && !pending.has(docId);
    if (complete && generation) {
      indexed.add(docId);
    } else {
      indexed.delete(docId);
    }
    return { complete, enriched };
  }

  return {
    enrich,
    isCurrent: (docId: string) => generation === 0 || indexed.has(docId),
    forget,
    close() {
      reset();
      clearTimeout(retry);
      channel.close();
    },
  };
}

import * as Y from 'yjs';

import { blockAPI } from './blocks';
import { copy, type Json } from './json';
import { assertSynchronous, type Lifetime, type Signal } from './lifetime';
import { readBlocks, snapshot } from './read-blocks';
import type { Change, WorkspaceBinding, WorkspaceInfo } from './workspace';
import { workspaceStorage } from './workspace-storage';

export function dataAPI(
  binding: WorkspaceBinding,
  id: string,
  lifetime: Lifetime,
  check: (cap?: string) => void,
  writer: boolean
) {
  function subscribe<T>(events: Signal<T>, callback: (value: T) => void) {
    check();
    return lifetime.add(events.subscribe(value => callback(copy(value))));
  }
  const workspaces = {
    get current() {
      check();
      return binding.current;
    },
    list: () => {
      check();
      return (
        binding.listWorkspaces?.() ?? (binding.current ? [binding.current] : [])
      );
    },
    onDidOpen: (callback: (ws: WorkspaceInfo) => void) =>
      subscribe(binding.opened, callback),
    onDidClose: (callback: (ws: WorkspaceInfo) => void) =>
      subscribe(binding.closed, callback),
  };
  const docs = {
    title(ws: WorkspaceInfo, id: string) {
      check();
      const { docCollection } = binding.require(ws);
      return docCollection.docs.has(id)
        ? docCollection.meta?.getDocMeta(id)?.title
        : undefined;
    },
    onDidChangeActive: (callback: (ws?: WorkspaceInfo) => void) =>
      subscribe(binding.activeChanged, callback),
    current: async () => {
      check();
      const ws = binding.current;
      if (!ws?.activeDocId) {
        return;
      }
      const handle = await docs.get(ws, ws.activeDocId);
      return binding.activeDocId === ws.activeDocId ? handle : undefined;
    },
    open(ws: WorkspaceInfo, id: string, blockId?: string) {
      check();
      const workspace = binding.require(ws);
      if (!workspace.docCollection.docs.has(id)) {
        throw new Error('Document no longer available');
      }
      if (!binding.openDoc) {
        throw new Error('Navigation unavailable');
      }
      binding.openDoc(id, blockId);
    },
    list: (ws: WorkspaceInfo) => {
      check();
      return [...binding.require(ws).docCollection.docs.keys()];
    },

    readBlocks(ws: WorkspaceInfo, docId: string, ids?: string[]) {
      return readBlocks(binding, lifetime, ws, docId, ids);
    },
    onDidChange: (ws: WorkspaceInfo, callback: (event: Change) => void) => {
      check();
      const bound = binding.require(ws);
      const off = binding.changes.subscribe(event => {
        if (binding.workspace === bound) {
          return callback(copy(event));
        }
      });
      const close = binding.closed.subscribe(() => subscription.dispose());
      const subscription = lifetime.add(() => {
        off();
        close();
      });
      return subscription;
    },
    async get(ws: WorkspaceInfo, docId: string) {
      const bound = binding.bindDocument(ws, docId, lifetime);
      if (!bound) {
        throw new Error(`Unknown document ${docId}`);
      }
      const { workspace, document, validate, isOpen, waitForLoad } = bound;
      if (!document.loaded) {
        document.load();
      }
      await waitForLoad();
      validate();
      const canWrite = writer
        ? await binding.docPermission?.(workspace, docId)
        : undefined;
      validate();

      const doc = document.spaceDoc;
      const blocks = doc.getMap<Y.Map<unknown>>('blocks');
      let writing = false;
      const writable = () =>
        writer &&
        !workspace.openOptions?.isSharedMode &&
        !(
          binding.activeDocId === docId &&
          (binding.readOnly || binding.editor?.(doc)?.store.readonly)
        ) &&
        (!canWrite || canWrite());
      const guard = (write = false) => {
        validate();
        if (!write) {
          return;
        }
        check('workspace.write');
        if (!writing) {
          throw new Error('Use DocHandle.transact');
        }
        if (!writable()) {
          throw new Error('Read-only document');
        }
      };
      return {
        id: docId,
        get canWrite() {
          guard();
          return writable();
        },
        ...blockAPI(blocks, guard, () => binding.editor?.(doc)),
        blocks() {
          guard();
          return [...blocks].map(([key, block]) => snapshot(key, block));
        },
        block(key: string) {
          guard();
          const block = blocks.get(key);
          return block && snapshot(key, block);
        },
        onDidChange(callback: (event: Change) => void) {
          guard();
          const subscription = docs.onDidChange(ws, event => {
            if (event.docId !== docId) {
              return;
            }
            if (!isOpen()) {
              subscription.dispose();
              return;
            }
            return callback(event);
          });
          return subscription;
        },
        transact(fn: () => unknown) {
          guard();
          check('workspace.write');
          if (!writable()) {
            throw new Error('Read-only document');
          }
          if (writing) {
            throw new Error('Nested transaction');
          }
          binding.transact(doc, id, () => {
            writing = true;
            try {
              assertSynchronous(fn(), 'Transactions');
            } finally {
              writing = false;
            }
          });
        },
        setText(blockId: string, text: string) {
          guard(true);
          if (typeof text !== 'string') {
            throw new Error('Expected text');
          }
          const content = blocks.get(blockId)?.get('prop:text');
          if (!(content instanceof Y.Text)) {
            throw new Error('Block has no text');
          }
          content.delete(0, content.length);
          content.insert(0, text);
        },
        ext(blockId: string) {
          guard();
          const root = doc.getMap<Y.Map<Json>>('ext:' + id);
          const get = () => {
            guard();
            return root.get(blockId);
          };
          return {
            get: (key: string) => copy(get()?.get(key)),
            entries: () => copy(get()?.toJSON() ?? {}),
            set(key: string, value: Json) {
              guard(true);
              if (!blocks.has(blockId)) {
                throw new Error('Unknown block');
              }
              const json = copy(value);
              if (!root.has(blockId)) {
                root.set(blockId, new Y.Map<Json>());
              }
              root.get(blockId)?.set(key, json);
            },
            delete(key: string) {
              guard(true);
              get()?.delete(key);
            },
          };
        },
      };
    },
  };

  return {
    docs,
    workspaces,
    storage: workspaceStorage(binding, id, lifetime, check),
  };
}

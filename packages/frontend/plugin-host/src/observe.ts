import type * as Y from 'yjs';

import type { Change } from './workspace';

// Use Yjs's own event type: a block can contain maps, arrays and rich text.
type ChangedType = Parameters<Y.Transaction['changed']['get']>[0];

// Paths can still be relative to a nested observer at afterTransaction.
// The first child below the root map holds the block ID.
function blockKey(target: ChangedType, root: object) {
  let child = target;
  while (child.parent && child.parent !== root) {
    child = child.parent;
  }
  return child.parent === root ? child._item?.parentSub : null;
}

export function observe(
  doc: Y.Doc,
  docId: string,
  notify: (change: Change) => void
) {
  const blocks = doc.getMap<Y.Map<unknown>>('blocks');
  const cleanup = (transaction: Y.Transaction) => {
    if (!transaction.local) {
      return;
    }
    // Yjs types the transaction table with a generic event, while a Y.Map
    // subscribes to the narrower YMapEvent. The table is keyed by identity.
    const changed: ReadonlyMap<
      object,
      Set<string | null>
    > = transaction.changed;
    for (const id of changed.get(blocks) ?? []) {
      if (id === null || blocks.has(id)) {
        continue;
      }
      for (const key of doc.share.keys()) {
        if (key.startsWith('ext:')) {
          doc.getMap(key).delete(id);
        }
      }
    }
  };
  const onChange = (transaction: Y.Transaction) => {
    const added = new Set<string>();
    const removed = new Set<string>();
    const changed = new Set<string>();
    // A remote root starts as an AbstractType. Yjs records its changed keys
    // even when it cannot yet dispatch map events to changedParentTypes.
    const roots = new Set<object>();
    for (const [name, root] of doc.share) {
      if (!name.startsWith('ext:')) {
        continue;
      }
      roots.add(root);
      for (const id of transaction.changed.get(root) ?? []) {
        if (id !== null && blocks.has(id)) {
          changed.add(id);
        }
      }
    }
    for (const [type, events] of transaction.changedParentTypes) {
      if (Object.is(type, blocks)) {
        for (const event of events) {
          if (event.target === blocks) {
            for (const [id, diff] of event.changes.keys) {
              switch (diff.action) {
                case 'delete':
                  removed.add(id);
                  break;
                case 'add':
                  added.add(id);
                  break;
                case 'update':
                  changed.add(id);
                  break;
              }
            }
          } else {
            const id = blockKey(event.target, blocks);
            if (id) {
              changed.add(id);
            }
          }
        }
      } else if (roots.has(type)) {
        for (const event of events) {
          if (event.target !== type) {
            const id = blockKey(event.target, type);
            if (id && blocks.has(id)) {
              changed.add(id);
            }
          }
        }
      }
    }
    for (const id of [...added, ...removed]) {
      changed.delete(id);
    }
    if (added.size + removed.size + changed.size) {
      notify({
        docId,
        added: [...added],
        changed: [...changed],
        removed: [...removed],
        origin:
          typeof transaction.origin === 'string'
            ? transaction.origin
            : undefined,
      });
    }
  };
  doc.on('beforeObserverCalls', cleanup);
  doc.on('afterTransaction', onChange);
  return () => {
    doc.off('beforeObserverCalls', cleanup);
    doc.off('afterTransaction', onChange);
  };
}

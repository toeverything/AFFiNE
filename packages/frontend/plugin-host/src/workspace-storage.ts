import type * as Y from 'yjs';

import { copy, type Json } from './json';
import { type Lifetime, Signal } from './lifetime';
import type { WorkspaceBinding } from './workspace';

export function workspaceStorage(
  binding: WorkspaceBinding,
  id: string,
  lifetime: Lifetime,
  check: (capability: string) => void
) {
  const map = (write = false) => {
    check('storage');
    if (write) {
      check('workspace.write');
    }
    return (
      write ? binding.writable() : binding.require()
    ).rootYDoc.getMap<Json>('plugin:' + id);
  };

  return {
    workspace: {
      entries: () => copy(map().toJSON()),
      onDidChange(fn: (keys: string[]) => void) {
        check('storage');
        const changes = new Signal<string[]>();
        const off = changes.subscribe(fn);
        let detach: (() => void) | undefined;
        const watch = () => {
          detach?.();
          if (!binding.current) {
            return;
          }
          const target = map();
          const changed = (event: Y.YMapEvent<Json>) =>
            changes.emit([...event.keysChanged]);
          target.observe(changed);
          detach = () => target.unobserve(changed);
        };
        watch();
        const open = binding.opened.subscribe(watch);
        const close = binding.closed.subscribe(() => {
          detach?.();
          detach = undefined;
        });
        return lifetime.add(() => {
          off();
          open();
          close();
          detach?.();
        });
      },
      get: (key: string) => copy(map().get(key)),
      set(key: string, value: Json) {
        map(true).set(key, copy(value));
      },
      delete: (key: string) => map(true).delete(key),
    },
    blobs: {
      async get(key: string) {
        check('storage');
        const workspace = binding.require();
        const result = await workspace.engine.blob.get(key);
        check('storage');
        if (binding.workspace !== workspace) {
          throw new Error('Closed workspace');
        }
        return result
          ? new Blob([new Uint8Array(result.data)], { type: result.mime })
          : undefined;
      },
      async put(blob: Blob) {
        check('storage');
        check('workspace.write');
        const workspace = binding.writable();
        const bytes = await blob.arrayBuffer();
        const key = Array.from(
          new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)),
          n => n.toString(16).padStart(2, '0')
        ).join('');
        check('workspace.write');
        if (binding.writable() !== workspace) {
          throw new Error('Closed workspace');
        }
        await workspace.engine.blob.set({
          key,
          data: new Uint8Array(bytes),
          mime: blob.type,
        });
        check('workspace.write');
        if (binding.workspace !== workspace) {
          throw new Error('Closed workspace');
        }
        return key;
      },
    },
  };
}

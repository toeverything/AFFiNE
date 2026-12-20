import type { Grant } from '../types/desktop';
import type { Desktop, NodePort, PluginIPC } from '../types/preload';

// Runs in Electron's isolated preload world. Keep both the raw IPC methods
// and the grants here. A plugin's port has no target parameter.
export function pluginPreload(ipc: PluginIPC) {
  let claimed = false;
  return (): Desktop | undefined => {
    if (claimed) {
      return;
    }
    claimed = true;
    const grants = new Map<string, Grant>();
    function lookup(id: string) {
      const grant = grants.get(id);
      if (!grant) {
        throw new Error('Unknown installation');
      }
      return grant;
    }
    function port(grant: Grant): NodePort {
      return {
        call: (method, args, event) => ipc.call(grant, method, args, event),
        events: () => ipc.events(grant),
        stop: () => ipc.stop(grant),
      };
    }
    return {
      safeMode: ipc.safeMode,
      choose: ipc.choose,
      install: ipc.install,
      async list() {
        const installed = await ipc.list();
        return installed.map(({ grant, node, ...entry }) => {
          grants.set(entry.id, grant);
          return { ...entry, node: node ? port(grant) : undefined };
        });
      },
      enable: (id, value) => ipc.enable(lookup(id), value),
      remove: id => ipc.remove(lookup(id)),
    };
  };
}

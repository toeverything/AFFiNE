import type { Desktop, NodePort } from '../types/preload';
import type { Handler, Source } from './plugin';

export type { Desktop };

type Listener = { name: string; fn: Handler };
type EventStream = {
  listeners: Set<Listener>;
  timer?: ReturnType<typeof setTimeout>;
};

const eventIntervalMs = 250;

let api: Desktop | undefined;

// Claim synchronously before importing any plugin code.
export function claimDesktop() {
  const preload = window as Window & {
    __takePluginHost?: () => Desktop | undefined;
  };
  api = preload.__takePluginHost?.();
  if (!api) {
    throw new Error('Desktop plugin host unavailable');
  }
  return api;
}

export const desktop = () => api;
export const nodePorts = new WeakMap<Source, ReturnType<typeof nodeBridge>>();

export function nodeBridge(port: NodePort) {
  let current: EventStream | undefined;

  function clear() {
    clearTimeout(current?.timer);
    current?.listeners.clear();
    current = undefined;
  }

  // Only one IPC read per plugin can be in flight. A late reply from a
  // stopped process belongs to its original listeners, never a new stream.
  function schedule(stream: EventStream) {
    stream.timer = setTimeout(() => {
      poll(stream).catch(error => {
        if (current === stream) {
          clear();
          console.error(error);
        }
      });
    }, eventIntervalMs);
  }

  async function poll(stream: EventStream) {
    const events = await port.events();
    for (const event of events) {
      for (const listener of stream.listeners) {
        if (listener.name !== event.name) {
          continue;
        }
        Promise.resolve()
          .then(() => {
            if (stream.listeners.has(listener)) {
              return listener.fn(...event.args);
            }
            return undefined;
          })
          .catch(console.error);
      }
    }
    if (current === stream) {
      schedule(stream);
    }
  }

  return {
    call: (method: string, args: unknown[]) => port.call(method, args),
    emit: async (name: string, args: unknown[]) => {
      await port.call(name, args, true);
    },
    stop: () => {
      clear();
      return port.stop();
    },
    onEvent(name: string, fn: Handler) {
      if (!current) {
        current = { listeners: new Set() };
        schedule(current);
      }
      const stream = current;
      const listener = { name, fn };
      stream.listeners.add(listener);
      return () => {
        stream.listeners.delete(listener);
        if (!stream.listeners.size && current === stream) {
          clear();
        }
      };
    },
  };
}

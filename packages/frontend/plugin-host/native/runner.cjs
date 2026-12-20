const { AsyncLocalStorage } = require('node:async_hooks');
const { pathToFileURL } = require('node:url');

// Each plugin gets one utility process. Each renderer has its own client ID,
// which must follow asynchronous calls back to the originating window.
const clients = new AsyncLocalStorage();
const handlers = new Map();
const disconnect = new Set();

globalThis.pluginClientId = () => clients.getStore();
globalThis.onPluginDisconnect = callback => {
  disconnect.add(callback);
  return () => disconnect.delete(callback);
};
globalThis.onPluginEvent = (name, callback) => {
  const listeners = handlers.get(name) ?? new Set();
  listeners.add(callback);
  handlers.set(name, listeners);
  return () => {
    listeners.delete(callback);
    if (!listeners.size && handlers.get(name) === listeners) {
      handlers.delete(name);
    }
  };
};

async function dispatch(plugin, request) {
  const { client, method, args } = request;
  if (request.close) {
    await Promise.allSettled(
      [...disconnect].map(async callback => callback(client))
    );
    return;
  }
  if (request.event) {
    const listeners = handlers.get(method) ?? [];
    await Promise.all([...listeners].map(async callback => callback(...args)));
    return;
  }
  if (!Object.hasOwn(plugin, method) || typeof plugin[method] !== 'function') {
    throw new Error('Unknown RPC method');
  }
  return plugin[method](...args);
}

process.parentPort.once('message', ({ ports: [port], data: entry }) => {
  globalThis.emitPluginEvent = (name, ...args) => {
    port.postMessage({ client: clients.getStore(), name, args });
  };

  const plugin = import(pathToFileURL(entry).href);
  port.on('message', ({ data: request }) => {
    clients.run(request.client, async () => {
      const { seq } = request;
      try {
        const result = await dispatch(await plugin, request);
        if (!request.close) {
          port.postMessage({ seq, result });
        }
      } catch (error) {
        if (!request.close) {
          port.postMessage({ seq, error: String(error) });
        }
      }
    });
  });
  port.start();
});

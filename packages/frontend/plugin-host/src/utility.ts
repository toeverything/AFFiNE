import { MessageChannelMain, utilityProcess } from 'electron';

import { bounded } from './lifetime';

type Session = { disconnect: Set<() => void> };
type QueuedEvent = { name: string; args: unknown[] };
type Job = {
  client: number;
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
};

// A utility process isolates crashes. Installed native code still has OS user privileges.
export function createUtility(
  id: string,
  cwd: string,
  runner: string,
  entry: string,
  remove: () => void
) {
  const { port1, port2 } = new MessageChannelMain();
  const child = utilityProcess.fork(runner, [], {
    cwd,
    serviceName: `Plugin: ${id}`,
    env: { PATH: process.env.PATH ?? '' },
  });
  const pending = new Map<number, Job>();
  const exit = Promise.withResolvers<void>();
  let stopping = false;
  function terminate() {
    if (!stopping) {
      stopping = true;
      child.kill();
    }
  }

  // WebContents IDs survive reloads. Give each connection its own ID so
  // an old asynchronous callback cannot send events to the new page.
  let nextClient = 0;
  const clients = new Map<
    Session,
    { client: number; events: QueuedEvent[]; detach: () => void }
  >();
  function release(session: Session) {
    const current = clients.get(session);
    if (!current) {
      return;
    }
    clients.delete(session);
    current.detach();
    for (const job of pending.values()) {
      if (job.client === current.client) {
        job.reject(new Error('Plugin client closed'));
      }
    }
    if (!clients.size) {
      terminate();
    } else if (!stopping) {
      port1.postMessage({ client: current.client, close: true });
    }
  }
  function connect(session: Session) {
    const existing = clients.get(session);
    if (existing) {
      return existing.client;
    }
    const client = ++nextClient;
    const close = () => release(session);
    session.disconnect.add(close);
    clients.set(session, {
      client,
      events: [],
      detach: () => session.disconnect.delete(close),
    });
    return client;
  }

  let seq = 0;
  port1.on('message', ({ data: reply }) => {
    if (stopping) {
      return;
    }
    if (reply.name && Array.isArray(reply.args)) {
      for (const { client, events } of clients.values()) {
        if (reply.client !== undefined && reply.client !== client) {
          continue;
        }
        if (events.length >= 512) {
          events.shift();
        }
        events.push({ name: reply.name, args: reply.args });
      }
      return;
    }
    const job = pending.get(reply.seq);
    if (!job) {
      return;
    }
    pending.delete(reply.seq);
    if (reply.error) {
      job.reject(new Error(reply.error));
    } else {
      job.resolve(reply.result);
    }
  });
  port1.start();
  child.once('exit', () => {
    stopping = true;
    port1.close();
    for (const client of clients.values()) {
      client.detach();
    }
    clients.clear();
    for (const job of pending.values()) {
      job.reject(new Error('Utility process stopped'));
    }
    pending.clear();
    remove();
    exit.resolve();
  });
  try {
    child.postMessage(entry, [port2]);
  } catch (error) {
    // Keep tracking the child even if startup failed before the first call.
    console.error('Plugin utility failed to start', error);
    terminate();
  }

  return {
    get stopping() {
      return stopping;
    },
    shutdown() {
      terminate();
      return bounded(() => exit.promise, 5000);
    },
    stopIfIdle() {
      if (!clients.size) {
        terminate();
      }
    },
    events: (session: Session) => clients.get(session)?.events.splice(0) ?? [],
    release,
    call(session: Session, method: string, args: unknown[], event = false) {
      if (stopping) {
        throw new Error('Utility process stopped');
      }
      const client = connect(session);
      const requestId = ++seq;
      let timeout: ReturnType<typeof setTimeout>;
      return new Promise<unknown>((resolve, reject) => {
        timeout = setTimeout(() => {
          reject(new Error('Utility process timed out'));
          terminate();
        }, 150000);
        pending.set(requestId, { client, resolve, reject });
        port1.postMessage({ client, seq: requestId, method, args, event });
      }).finally(() => {
        clearTimeout(timeout);
        pending.delete(requestId);
      });
    },
  };
}

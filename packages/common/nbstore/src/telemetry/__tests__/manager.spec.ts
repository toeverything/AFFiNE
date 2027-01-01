import 'fake-indexeddb/auto';

import { expect, test, vi } from 'vitest';

import { AutoReconnectConnection } from '../../connection';
import { TelemetryManager } from '../manager';
import type { TelemetryContext, TelemetryEvent } from '../types';

const { connectSocket } = vi.hoisted(() => ({ connectSocket: vi.fn() }));

// keeps the real connection states, only the socket itself is replaced
vi.mock('../../impls/cloud/socket', () => ({
  SocketConnection: class extends AutoReconnectConnection {
    override doConnect() {
      return connectSocket();
    }
    override doDisconnect() {}
  },
}));

const context: TelemetryContext = {
  enabled: true,
  isAuthed: false,
  isSelfHosted: false,
  channel: 'stable',
  officialEndpoint: 'https://example.com',
};

const baseEvent: TelemetryEvent = {
  schemaVersion: 1,
  eventName: 'openDoc',
  clientId: 'client-1',
  eventId: 'event-1',
};

test('telemetry manager retries with backoff and flushes on success', async () => {
  const fetchMock = vi
    .fn()
    .mockResolvedValueOnce({
      ok: false,
      status: 500,
      text: async () => 'fail',
    })
    .mockResolvedValueOnce({
      ok: true,
      json: async () => ({ ok: true, accepted: 1, dropped: 0 }),
    });

  globalThis.fetch = fetchMock as any;
  (globalThis as any).BUILD_CONFIG = { appVersion: 'test' };

  const manager = new TelemetryManager({
    retryBaseMs: 10,
    retryMaxMs: 10,
    maxBatchEvents: 5,
  });
  await manager.setContext(context);

  await manager.track(baseEvent);
  const first = await manager.flush();
  expect(first.ok).toBe(false);
  expect(manager.getQueueState().size).toBe(1);
  expect(manager.getQueueState().nextRetryAt).toBeDefined();

  await vi.waitFor(() => {
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(manager.getQueueState().size).toBe(0);
  });
});

test('telemetry queue caps entries and drops oldest', async () => {
  (globalThis as any).BUILD_CONFIG = { appVersion: 'test' };
  globalThis.fetch = vi.fn() as any;

  const manager = new TelemetryManager({
    maxQueueEntries: 2,
    maxQueueBytes: 10_000,
  });
  await manager.setContext({
    ...context,
    officialEndpoint: '',
  });

  await manager.track({ ...baseEvent, eventId: 'event-1' });
  await manager.track({ ...baseEvent, eventId: 'event-2' });
  await manager.track({ ...baseEvent, eventId: 'event-3' });

  expect(manager.getQueueState().size).toBe(2);
});

test('stores and sends nothing until the user opts in', async () => {
  const fetchMock = vi.fn();
  globalThis.fetch = fetchMock as any;

  const manager = new TelemetryManager();
  await manager.setContext({ ...context, enabled: false });

  expect(await manager.track(baseEvent)).toEqual({ queued: false });
  await manager.flush();

  expect(manager.getQueueState().size).toBe(0);
  expect(fetchMock).not.toHaveBeenCalled();
});

test('drops events that are still queued when the user opts out', async () => {
  const fetchMock = vi.fn();
  globalThis.fetch = fetchMock as any;

  const manager = new TelemetryManager();
  // without an endpoint events stay in the queue
  await manager.setContext({ ...context, officialEndpoint: '' });
  await manager.track(baseEvent);
  expect(manager.getQueueState().size).toBe(1);

  await manager.setContext({ ...context, enabled: false });
  expect(manager.getQueueState().size).toBe(0);

  // the next session must not find them either
  const next = new TelemetryManager();
  await next.setContext(context);
  await next.flush();
  expect(fetchMock).not.toHaveBeenCalled();
});

async function persistEvent() {
  const manager = new TelemetryManager();
  // without an endpoint events stay in the queue
  await manager.setContext({ ...context, officialEndpoint: '' });
  await manager.track(baseEvent);
  expect(manager.getQueueState().size).toBe(1);
}

test.each([
  ['stays opted out', false],
  ['opts in again right away', true],
])(
  'does not send a batch that was loading when the user opted out and %s',
  async (_, optInAgain) => {
    await persistEvent();
    const fetchMock = vi.fn();
    globalThis.fetch = fetchMock as any;

    // the queue of a new manager is still loading during this
    const manager = new TelemetryManager();
    const optedIn = manager.setContext(context);
    const flushed = manager.flush();
    const optedOut = manager.setContext({ ...context, enabled: false });
    if (optInAgain) {
      await manager.setContext(context);
    }
    await Promise.all([optedIn, flushed, optedOut]);
    await manager.flush();

    expect(fetchMock).not.toHaveBeenCalled();
    expect(manager.getQueueState().size).toBe(0);
  }
);

test('aborts a request that is being sent when the user opts out', async () => {
  let signal: AbortSignal | undefined;
  globalThis.fetch = vi.fn((_url, init) => {
    signal = init.signal;
    return new Promise((_resolve, reject) => {
      init.signal.addEventListener('abort', () => reject(init.signal.reason));
    });
  }) as any;

  const manager = new TelemetryManager();
  await manager.setContext(context);
  await manager.track(baseEvent);
  const flushed = manager.flush();
  await vi.waitFor(() => expect(signal).toBeDefined());

  await manager.setContext({ ...context, enabled: false });
  expect(signal?.aborted).toBe(true);
  expect((await flushed).ok).toBe(false);
  // no retry is planned
  expect(manager.getQueueState().nextRetryAt).toBeUndefined();
});

test('sends again after opting out while the socket was connecting', async () => {
  const emitWithAck = vi.fn().mockResolvedValue({
    data: { ok: true, accepted: 1, dropped: 0 },
  });
  connectSocket.mockReturnValueOnce(new Promise(() => {}));
  connectSocket.mockResolvedValue({ socket: { emitWithAck } });

  const authed = { ...context, isAuthed: true };
  const manager = new TelemetryManager();
  await manager.setContext(authed);
  await manager.track(baseEvent);
  const flushed = manager.flush();
  await vi.waitFor(() => expect(connectSocket).toHaveBeenCalledTimes(1));

  await manager.setContext({ ...authed, enabled: false });
  expect((await flushed).ok).toBe(false);

  await manager.setContext(authed);
  await manager.track({ ...baseEvent, eventId: 'event-2' });
  await vi.waitFor(() => expect(manager.getQueueState().size).toBe(0));

  const sent = emitWithAck.mock.calls.flatMap(([, batch]) => batch.events);
  expect(sent.map(event => event.eventId)).toEqual(['event-2']);
});

import 'fake-indexeddb/auto';

import { openDB } from 'idb';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { TelemetryManager } from '../manager';

vi.mock('../../impls/cloud/socket', () => ({ SocketConnection: vi.fn() }));

describe('telemetry HTTP timeout lifecycle', () => {
  let manager: TelemetryManager;

  beforeEach(async () => {
    const db = await openDB('affine-telemetry', 1, {
      upgrade(db) {
        db.createObjectStore('events', { keyPath: 'id', autoIncrement: true });
      },
    });
    await db.clear('events');
    db.close();
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    vi.stubGlobal('BUILD_CONFIG', { appVersion: 'test' });
    manager = new TelemetryManager({ retryBaseMs: 30_000 });
    await manager.track({
      schemaVersion: 1,
      eventName: 'openDoc',
      clientId: 'client-1',
      eventId: 'event-1',
    });
    await manager.flush();
  });

  afterEach(async () => {
    await manager.setContext({
      isAuthed: false,
      isSelfHosted: false,
      channel: 'stable',
      officialEndpoint: '',
    });
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it.each(['network error', 'HTTP error', 'success'])(
    'removes the request timeout after %s',
    async outcome => {
      let signal: AbortSignal | undefined;
      vi.stubGlobal(
        'fetch',
        vi.fn(async (_url, options) => {
          signal = options.signal;
          if (outcome === 'network error') {
            throw new TypeError('offline');
          }
          return new Response(
            outcome === 'success'
              ? JSON.stringify({ ok: true, accepted: 1, dropped: 0 })
              : 'unavailable',
            { status: outcome === 'success' ? 200 : 503 }
          );
        })
      );
      await manager.setContext({
        isAuthed: false,
        isSelfHosted: false,
        channel: 'stable',
        officialEndpoint: 'https://example.com',
      });

      const result = await manager.flush();

      expect(result.ok).toBe(outcome === 'success');
      expect(signal).toBeInstanceOf(AbortSignal);
      expect(vi.getTimerCount()).toBe(outcome === 'success' ? 0 : 1);
      vi.advanceTimersByTime(10_000);
      expect(signal?.aborted).toBe(false);
    }
  );
});

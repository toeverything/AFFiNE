import { expect, test, vi } from 'vitest';

import { TelemetryQueue } from '../queue';
import type { TelemetryEvent } from '../types';

const event: TelemetryEvent = {
  schemaVersion: 1,
  eventName: 'openDoc',
  clientId: 'client',
  eventId: 'first',
};

test('keeps a bounded, flushable queue without IndexedDB', async () => {
  vi.stubGlobal('indexedDB', undefined);
  try {
    const queue = new TelemetryQueue(2, 10_000);
    await queue.enqueue(event);
    await queue.enqueue({ ...event, eventId: 'second' });
    await queue.enqueue({ ...event, eventId: 'third' });

    const items = await queue.peek(2);
    expect(items.map(item => item.event.eventId)).toEqual(['second', 'third']);
    await queue.remove([items[0].id]);
    expect(await queue.peek(2)).toEqual([items[1]]);
  } finally {
    vi.unstubAllGlobals();
  }
});

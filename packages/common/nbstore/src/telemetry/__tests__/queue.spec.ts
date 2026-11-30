import 'fake-indexeddb/auto';

import { openDB } from 'idb';
import { beforeEach, describe, expect, it } from 'vitest';

import { TelemetryQueue } from '../queue';
import type { TelemetryEvent } from '../types';

const event: TelemetryEvent = {
  schemaVersion: 1,
  eventName: 'openDoc',
  clientId: 'client-1',
  eventId: 'event-1',
};

beforeEach(async () => {
  const db = await openDB('affine-telemetry', 1, {
    upgrade(db) {
      db.createObjectStore('events', { keyPath: 'id', autoIncrement: true });
    },
  });
  await db.clear('events');
  db.close();
});

describe('telemetry queue byte budget', () => {
  it('charges UTF-8 bytes for multilingual event fields', async () => {
    const unicodeEvent = { ...event, params: { title: '中文笔记 😀' } };
    const json = JSON.stringify(unicodeEvent);
    const bytes = new TextEncoder().encode(json).byteLength;
    expect(bytes).toBeGreaterThan(json.length);

    const queue = new TelemetryQueue(10, bytes - 1);
    await queue.enqueue(unicodeEvent);

    expect(await queue.peek(10)).toEqual([]);
  });

  it('retains an event that exactly fits the byte budget', async () => {
    const bytes = new TextEncoder().encode(JSON.stringify(event)).byteLength;
    const queue = new TelemetryQueue(10, bytes);

    await queue.enqueue(event);

    expect((await queue.peek(10)).map(item => item.event)).toEqual([event]);
  });

  it('recalculates legacy character counts before enforcing persisted limits', async () => {
    const unicodeEvent = { ...event, params: { title: '中文笔记 😀' } };
    const json = JSON.stringify(unicodeEvent);
    const db = await openDB('affine-telemetry', 1);
    await db.add('events', {
      event: unicodeEvent,
      size: json.length,
      addedAt: Date.now(),
    });
    db.close();

    const queue = new TelemetryQueue(10, json.length);

    expect(await queue.peek(10)).toEqual([]);
  });
});

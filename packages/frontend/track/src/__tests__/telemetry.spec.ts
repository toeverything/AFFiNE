import { beforeEach, expect, test, vi } from 'vitest';

import type * as Telemetry from '../telemetry';
import type { TelemetryEvent } from '../telemetry';

const event: TelemetryEvent = {
  schemaVersion: 1,
  eventName: 'openDoc',
  clientId: 'client-1',
  eventId: 'event-1',
};

function createTransport() {
  return {
    setContext: vi.fn(),
    track: vi.fn().mockResolvedValue({ queued: true }),
  };
}

let telemetry: typeof Telemetry;

beforeEach(async () => {
  (globalThis as any).BUILD_CONFIG = { appBuildType: 'stable' };
  // the module keeps the context and pending events
  vi.resetModules();
  telemetry = await import('../telemetry');
});

test('drops events until the user opts in', async () => {
  expect(await telemetry.sendTelemetryEvent(event)).toEqual({ queued: false });

  const transport = createTransport();
  telemetry.setTelemetryTransport(transport);
  expect(await telemetry.sendTelemetryEvent(event)).toEqual({ queued: false });

  // events from before are not replayed
  telemetry.setTelemetryContext({ enabled: true });
  telemetry.setTelemetryTransport(transport);
  expect(transport.track).not.toHaveBeenCalled();

  expect(await telemetry.sendTelemetryEvent(event)).toEqual({ queued: true });
  expect(transport.track).toHaveBeenCalledTimes(1);
});

test('drops pending events when the user opts out', async () => {
  telemetry.setTelemetryContext({ enabled: true });
  expect(await telemetry.sendTelemetryEvent(event)).toEqual({ queued: true });

  telemetry.setTelemetryContext({ enabled: false });
  telemetry.setTelemetryContext({ enabled: true });
  const next = { ...event, eventId: 'event-2' };
  await telemetry.sendTelemetryEvent(next);

  const transport = createTransport();
  telemetry.setTelemetryTransport(transport);
  await vi.waitFor(() => expect(transport.track).toHaveBeenCalled());
  expect(transport.track.mock.calls).toEqual([[next]]);
});

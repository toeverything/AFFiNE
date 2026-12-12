import { describe, expect, test } from 'vitest';

import { getCoalescedSamples } from '../../event/utils.js';

describe('getCoalescedSamples', () => {
  test('should fall back to the event itself when no samples are exposed', () => {
    const event = new PointerEvent('pointermove');

    // Synthetic events expose an empty coalesced list. The drag must still see
    // them, otherwise every programmatic pointer move would be swallowed.
    const samples = getCoalescedSamples(event);

    expect(samples).toContain(event);
  });

  test('should keep the samples the browser reports', () => {
    const first = new PointerEvent('pointermove');
    const second = new PointerEvent('pointermove');
    const event = new PointerEvent('pointermove');
    event.getCoalescedEvents = () => [first, second, event];

    expect(getCoalescedSamples(event)).toEqual([first, second, event]);
  });

  test('should append the dispatched event when the browser omits it', () => {
    const first = new PointerEvent('pointermove');
    const event = new PointerEvent('pointermove');
    event.getCoalescedEvents = () => [first];

    expect(getCoalescedSamples(event)).toEqual([first, event]);
  });
});

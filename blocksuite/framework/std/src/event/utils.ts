import type { IPoint } from '@blocksuite/global/gfx';

export function isFarEnough(a: IPoint, b: IPoint) {
  const dx = a.x - b.x;
  const dy = a.y - b.y;
  return Math.pow(dx, 2) + Math.pow(dy, 2) > 4;
}

/**
 * Collect the raw pointer samples that the browser folded into `event`.
 *
 * Pen digitizers report at a far higher rate than the display refresh rate, so
 * browsers coalesce everything sampled between two frames and dispatch a single
 * `pointermove`. Those samples carry both position *and* pressure, and they are
 * only reachable through `getCoalescedEvents()`, so ignoring them draws every
 * stroke from a thinned, frame-spaced point list.
 *
 * Never returns an empty list: it falls back to `event` itself when the samples
 * cannot be recovered, which is the case for synthetic events and for browsers
 * without the API.
 */
export function getCoalescedSamples(event: PointerEvent): PointerEvent[] {
  if (typeof event.getCoalescedEvents !== 'function') return [event];

  try {
    const samples = event.getCoalescedEvents();
    // The dispatched event is normally part of the returned list already, but
    // never let it get dropped.
    return samples.includes(event) ? samples : [...samples, event];
  } catch {
    return [event];
  }
}

export function center(a: IPoint, b: IPoint) {
  return {
    x: (a.x + b.x) / 2,
    y: (a.y + b.y) / 2,
  };
}

export const toLowerCase = <T extends string>(str: T): Lowercase<T> =>
  str.toLowerCase() as Lowercase<T>;

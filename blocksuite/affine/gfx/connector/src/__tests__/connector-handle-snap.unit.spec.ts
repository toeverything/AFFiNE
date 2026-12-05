import { describe, expect, test } from 'vitest';

import { resolveHandleDragTarget } from '../connector-handle-snap';

describe('resolveHandleDragTarget', () => {
  test('leaves the pointer untouched and reports not snapped without shift', () => {
    const result = resolveHandleDragTarget([103, 47], [0, 0], false);

    expect(result).toEqual({ snapped: false, position: [103, 47] });
  });

  test('snaps to the nearest 15 degree step around the other endpoint with shift', () => {
    // 10 degrees from the +x axis -> snaps to 15 degrees
    const radius = 100;
    const angle = (10 * Math.PI) / 180;
    const pointer: [number, number] = [
      radius * Math.cos(angle),
      radius * Math.sin(angle),
    ];

    const result = resolveHandleDragTarget(pointer, [0, 0], true);

    expect(result.snapped).toBe(true);
    expect(result.position[0]).toBeCloseTo(96.5926, 3);
    expect(result.position[1]).toBeCloseTo(25.8819, 3);
  });

  test('snaps relative to the other endpoint position, not the origin', () => {
    // other endpoint at (200, 300); pointer is slightly off horizontal to the right
    const result = resolveHandleDragTarget([300, 305], [200, 300], true);

    expect(result.snapped).toBe(true);
    expect(result.position[0]).toBeCloseTo(200 + Math.hypot(100, 5), 6);
    expect(result.position[1]).toBeCloseTo(300, 6);
  });

  test('keeps the distance from the other endpoint', () => {
    const other: [number, number] = [-40, 25];
    const pointer: [number, number] = [17, 133];

    const result = resolveHandleDragTarget(pointer, other, true);

    const before = Math.hypot(pointer[0] - other[0], pointer[1] - other[1]);
    const after = Math.hypot(
      result.position[0] - other[0],
      result.position[1] - other[1]
    );
    expect(after).toBeCloseTo(before, 6);
  });

  test('returns the pointer unchanged when it sits on the other endpoint', () => {
    const result = resolveHandleDragTarget([5, 5], [5, 5], true);

    expect(result).toEqual({ snapped: true, position: [5, 5] });
  });
});

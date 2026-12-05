import { describe, expect, test } from 'vitest';

import {
  getConnectorEndpointPoint,
  resolveConnectorDragPoint,
} from '../connector-snap';

describe('resolveConnectorDragPoint', () => {
  test('leaves the point untouched and reports not snapped without shift', () => {
    const result = resolveConnectorDragPoint({
      origin: [0, 0],
      point: [103, 47],
      shift: false,
    });

    expect(result).toEqual({ point: [103, 47], snapped: false });
  });

  test('snaps to the nearest 15 degrees when shift is held', () => {
    // 10 degrees from the +x axis -> snaps to 15 degrees
    const radius = 100;
    const angle = (10 * Math.PI) / 180;

    const result = resolveConnectorDragPoint({
      origin: [0, 0],
      point: [radius * Math.cos(angle), radius * Math.sin(angle)],
      shift: true,
    });

    expect(result.snapped).toBe(true);
    expect(result.point[0]).toBeCloseTo(96.5926, 3);
    expect(result.point[1]).toBeCloseTo(25.8819, 3);
  });

  test('a point at ~3.4 degrees snaps to 0 degrees, keeping the distance', () => {
    const result = resolveConnectorDragPoint({
      origin: [0, 0],
      point: [100, 6],
      shift: true,
    });

    expect(result.snapped).toBe(true);
    expect(result.point[0]).toBeCloseTo(Math.hypot(100, 6));
    expect(result.point[1]).toBeCloseTo(0);
  });

  test('snaps around a non-zero origin', () => {
    const result = resolveConnectorDragPoint({
      origin: [200, 300],
      point: [300, 305],
      shift: true,
    });

    expect(result.snapped).toBe(true);
    expect(result.point[0]).toBeCloseTo(200 + Math.hypot(100, 5), 6);
    expect(result.point[1]).toBeCloseTo(300, 6);
  });

  test('keeps the distance from the origin', () => {
    const origin: [number, number] = [-40, 25];
    const point: [number, number] = [17, 133];

    const result = resolveConnectorDragPoint({ origin, point, shift: true });

    const before = Math.hypot(point[0] - origin[0], point[1] - origin[1]);
    const after = Math.hypot(
      result.point[0] - origin[0],
      result.point[1] - origin[1]
    );
    expect(after).toBeCloseTo(before, 6);
  });

  test('a zero-length drag with shift yields the unchanged point as a free target', () => {
    // `snapped` means "shift is held", so the target stays free (unbound)
    // even when there is no angle to snap to.
    const result = resolveConnectorDragPoint({
      origin: [10, 10],
      point: [10, 10],
      shift: true,
    });

    expect(result).toEqual({ point: [10, 10], snapped: true });
  });
});

describe('resolveConnectorDragPoint diagonal tie break', () => {
  const offsets = (origin: number[], point: number[]) => [
    point[0] - origin[0],
    point[1] - origin[1],
  ];

  test.each([
    [45, 1, 1],
    [135, -1, 1],
    [-135, -1, -1],
    [-45, 1, -1],
  ])(
    'makes the horizontal offset strictly larger at %i degrees',
    (angle, signX, signY) => {
      const origin = [123.456789, -987.654321];
      const radian = (angle * Math.PI) / 180;
      const { point } = resolveConnectorDragPoint({
        origin: [origin[0], origin[1]],
        point: [
          origin[0] + 200 * Math.cos(radian),
          origin[1] + 200 * Math.sin(radian),
        ],
        shift: true,
      });

      const [dx, dy] = offsets(origin, point);
      // directions are preserved
      expect(Math.sign(dx)).toBe(signX);
      expect(Math.sign(dy)).toBe(signY);
      // the tie is broken by more than the router's 0.01 rounding can undo
      expect(Math.abs(dx) - Math.abs(dy)).toBeGreaterThan(0.02);
      // and stays far below a visible distance
      expect(Math.abs(dx) - Math.abs(dy)).toBeLessThan(0.1);
    }
  );

  test('does not move points that are not on a diagonal', () => {
    const origin: [number, number] = [10, 20];
    const { point } = resolveConnectorDragPoint({
      origin,
      point: [10 + 100, 20 + 5],
      shift: true,
    });

    // 2.86 degrees -> 0 degrees: purely horizontal, nothing to break
    expect(point[1]).toBeCloseTo(20, 9);
    expect(point[0]).toBeCloseTo(10 + Math.hypot(100, 5), 9);
  });

  test('does not touch a zero-length drag', () => {
    const { point } = resolveConnectorDragPoint({
      origin: [5, 5],
      point: [5, 5],
      shift: true,
    });

    expect(point).toEqual([5, 5]);
  });
});

describe('getConnectorEndpointPoint', () => {
  test('uses the free endpoint position when it is not bound', () => {
    const connector = {
      source: { position: [12, 34] as [number, number] },
      target: { position: [56, 78] as [number, number] },
      absolutePath: [
        [99, 99],
        [88, 88],
      ] as [number, number][],
    };

    expect(getConnectorEndpointPoint(connector, 'source', [0, 0])).toEqual([
      12, 34,
    ]);
    expect(getConnectorEndpointPoint(connector, 'target', [0, 0])).toEqual([
      56, 78,
    ]);
  });

  test('uses the first / last absolute path point when the endpoint is bound', () => {
    // for a bound endpoint, `position` is relative to the element
    const connector = {
      source: { id: 'a', position: [1, 0.5] as [number, number] },
      target: { id: 'b', position: [0, 0.5] as [number, number] },
      absolutePath: [
        [200, 150],
        [250, 150],
        [300, 180],
      ] as [number, number][],
    };

    expect(getConnectorEndpointPoint(connector, 'source', [0, 0])).toEqual([
      200, 150,
    ]);
    expect(getConnectorEndpointPoint(connector, 'target', [0, 0])).toEqual([
      300, 180,
    ]);
  });

  test('falls back to the given point, never [0, 0], when the path is empty', () => {
    const connector = {
      source: { id: 'a' },
      target: { id: 'b' },
      absolutePath: [] as [number, number][],
    };

    expect(getConnectorEndpointPoint(connector, 'source', [5, 6])).toEqual([
      5, 6,
    ]);
    expect(getConnectorEndpointPoint(connector, 'target', [7, 8])).toEqual([
      7, 8,
    ]);
  });

  test('returns undefined when the path is empty and no fallback is given', () => {
    const connector = {
      source: { id: 'a' },
      target: { id: 'b' },
      absolutePath: [] as [number, number][],
    };

    expect(getConnectorEndpointPoint(connector, 'target')).toBeUndefined();
  });
});

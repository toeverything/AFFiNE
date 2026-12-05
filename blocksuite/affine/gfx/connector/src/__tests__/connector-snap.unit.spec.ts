import { describe, expect, test } from 'vitest';

import {
  getConnectorSourcePoint,
  resolveConnectorDragPoint,
} from '../connector-snap';

describe('resolveConnectorDragPoint', () => {
  test('leaves the point untouched when shift is not held', () => {
    const result = resolveConnectorDragPoint({
      origin: [0, 0],
      point: [100, 7],
      shift: false,
    });

    expect(result).toEqual({ point: [100, 7], snapped: false });
  });

  test('snaps to the nearest 15 degrees when shift is held', () => {
    // a point at ~3.4 degrees snaps to 0 degrees, keeping the distance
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
      origin: [50, 50],
      point: [52, 150],
      shift: true,
    });

    expect(result.snapped).toBe(true);
    expect(result.point[0]).toBeCloseTo(50);
    expect(result.point[1]).toBeCloseTo(50 + Math.hypot(2, 100));
  });

  test('reports not snapped when the point coincides with the origin', () => {
    const result = resolveConnectorDragPoint({
      origin: [10, 10],
      point: [10, 10],
      shift: true,
    });

    expect(result).toEqual({ point: [10, 10], snapped: false });
  });
});

describe('getConnectorSourcePoint', () => {
  test('uses the free source position when the source is not bound', () => {
    const point = getConnectorSourcePoint(
      { source: { position: [12, 34] }, absolutePath: [[99, 99]] },
      [0, 0]
    );

    expect(point).toEqual([12, 34]);
  });

  test('uses the first absolute path point when the source is bound', () => {
    // for a bound source, `position` is relative to the element
    const point = getConnectorSourcePoint(
      {
        source: { id: 'shape', position: [1, 0.5] },
        absolutePath: [[200, 150]],
      },
      [0, 0]
    );

    expect(point).toEqual([200, 150]);
  });

  test('falls back to the given point when nothing else is known', () => {
    const point = getConnectorSourcePoint(
      { source: { id: 'shape' }, absolutePath: [] },
      [5, 6]
    );

    expect(point).toEqual([5, 6]);
  });
});

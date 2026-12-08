import { describe, expect, test } from 'vitest';

import { getSolidStrokePoints } from '../gfx/perfect-freehand/get-solid-stroke-points.js';

describe('getSolidStrokePoints', () => {
  test('should terminate the stroke on the last input point', () => {
    const points = Array.from(
      { length: 11 },
      (_, i): [number, number, number] => [i * 20, 0, 0.5]
    );
    const lastInputX = points[points.length - 1][0];

    const outline = getSolidStrokePoints(points, 10);
    const maxX = Math.max(...outline.map(([x]) => x));

    // The outline ends with a round cap of radius `size * easing(0.5) ≈ 7.07`
    // centred on the last stroke point, so a stroke that terminates on its
    // final input has to extend past that input — but never by more than the
    // cap radius.
    //
    // Without `last`, the streamline interpolation (`t = 0.575`) stops the
    // stroke ~14.8px short of `lastInputX`, which is the "strokes end early"
    // regression this guards.
    expect(maxX).toBeGreaterThan(lastInputX);
    expect(maxX).toBeLessThan(lastInputX + 10);
  });

  test('should still produce an outline for a single point', () => {
    expect(getSolidStrokePoints([[5, 5, 0.5]], 10).length).toBeGreaterThan(0);
  });

  test('should produce an empty outline for no points', () => {
    expect(getSolidStrokePoints([], 10)).toEqual([]);
  });
});

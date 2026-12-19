import type { IVec, IVec3 } from '../model/index.js';
import { getStroke } from './get-stroke.js';

export function getSolidStrokePoints(
  points: (IVec | IVec3)[],
  lineWidth: number
) {
  return getStroke(points, {
    size: lineWidth,
    thinning: 0.6,
    streamline: 0.5,
    smoothing: 0.5,
    easing: t => Math.sin((t * Math.PI) / 2),
    simulatePressure: points[0]?.length === 2,
    // The stored points are the ground truth of the stroke, so terminate the
    // outline on the last one. Without it the streamline interpolation
    // (`t = 0.15 + (1 - streamline) * 0.85 = 0.575`) leaves the tip 42.5%
    // short of the last input point, which makes every stroke end early.
    last: true,
  });
}

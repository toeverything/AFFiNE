import type { IVec } from '@blocksuite/global/gfx';
import { snapPointToAngle } from '@blocksuite/global/gfx';

/**
 * Where an endpoint's angle is measured from: a fixed point, or the anchors of
 * an element the endpoint is bound to without a fixed anchor of its own. Such
 * an endpoint sits on whichever anchor is nearest to the other end, so the
 * anchor has to be picked together with the snapped point.
 */
export type SnapOrigin = IVec | { anchors: readonly IVec[] };

/**
 * Decides where a connector endpoint should go while it is being dragged.
 *
 * With `shift` held the point is snapped to 15 degree steps around `origin`
 * and `snapped` is true: the caller should treat the result as a free point
 * (no element binding or highlight). `snapped` means "shift is held", so a
 * zero-length drag (`point` equals `origin`) still yields `snapped: true` with
 * the unchanged point. Without `shift`, or without an `origin` to measure from,
 * the point is returned as is and `snapped` is false.
 *
 * On a diagonal the horizontal and vertical offsets are equal up to float
 * noise, and the connector path generators pick their orientation by comparing
 * them. Left alone, the winner flips from one pointer move to the next and the
 * connector flickers, so the tie is broken the same way every time.
 */
export function resolveConnectorDragPoint({
  origin,
  point,
  shift,
}: {
  origin: SnapOrigin | undefined;
  point: IVec;
  shift: boolean;
}): { point: IVec; snapped: boolean } {
  if (!shift || !origin) return { point, snapped: false };

  return {
    point: isAnchors(origin)
      ? snapAroundFloatingAnchor(origin.anchors, point)
      : snapAround(origin, point),
    snapped: true,
  };
}

function isAnchors(origin: SnapOrigin): origin is { anchors: readonly IVec[] } {
  return 'anchors' in origin;
}

const SNAP_STEP_DEGREES = 15;

// keeps a snapped point clear of the border between two anchors' territories
const ANCHOR_TERRITORY_MARGIN = 0.1;

function snapAround(origin: IVec, point: IVec): IVec {
  return breakDiagonalTie(
    origin,
    snapPointToAngle(origin, point, SNAP_STEP_DEGREES)
  );
}

/**
 * Snaps around an endpoint that sits on the anchor nearest to the dragged
 * point. A snapped point is only usable if that anchor is still the nearest one
 * once the point is applied: otherwise the endpoint jumps to another anchor and
 * the angle is no longer a 15 degree step.
 *
 * So for every anchor and every 15 degree direction, the point at the pointer's
 * distance along that ray is pulled back to the anchor's own territory if it
 * left it, and the candidate closest to the pointer wins. Usually that is just
 * the regular snap; near the border between two anchors it slides along the
 * snapped line instead of jumping.
 */
function snapAroundFloatingAnchor(anchors: readonly IVec[], point: IVec): IVec {
  let best: IVec | undefined;
  let bestDistance = Number.POSITIVE_INFINITY;

  for (const anchor of anchors) {
    const radius = Math.hypot(point[0] - anchor[0], point[1] - anchor[1]);

    for (let step = 0; step < 360 / SNAP_STEP_DEGREES; step++) {
      const radian = (step * SNAP_STEP_DEGREES * Math.PI) / 180;
      const direction: IVec = [Math.cos(radian), Math.sin(radian)];
      const tieOffsetX = diagonalTieOffsetX(direction[0], direction[1]);

      const reach = Math.min(
        radius,
        territoryReach(anchor, direction, anchors, tieOffsetX) -
          ANCHOR_TERRITORY_MARGIN
      );
      if (reach < 0) continue;

      const candidate = breakDiagonalTie(anchor, [
        anchor[0] + direction[0] * reach,
        anchor[1] + direction[1] * reach,
      ]);
      if (!isNearestAnchor(anchor, candidate, anchors)) continue;

      const distance = Math.hypot(
        candidate[0] - point[0],
        candidate[1] - point[1]
      );
      if (distance < bestDistance) {
        best = candidate;
        bestDistance = distance;
      }
    }
  }

  return best ?? point;
}

/**
 * How far along `direction` from `anchor` the anchor stays the nearest one.
 * For another anchor B and optional horizontal diagonal tie break `tieOffsetX`,
 * |P - B|^2 = |P - A|^2 with P = A + [tieOffsetX, 0] + t * direction gives
 * t = (|A - B|^2 - 2 * tieOffsetX * (B_x - A_x)) / (2 * direction . (B - A)).
 */
function territoryReach(
  anchor: IVec,
  direction: IVec,
  anchors: readonly IVec[],
  tieOffsetX = 0
) {
  let reach = Number.POSITIVE_INFINITY;
  for (const other of anchors) {
    if (other === anchor) continue;

    const dx = other[0] - anchor[0];
    const dy = other[1] - anchor[1];
    const ahead = direction[0] * dx + direction[1] * dy;
    if (ahead <= 0) continue;

    reach = Math.min(
      reach,
      (dx * dx + dy * dy - 2 * tieOffsetX * dx) / (2 * ahead)
    );
  }
  return reach;
}

function isNearestAnchor(anchor: IVec, point: IVec, anchors: readonly IVec[]) {
  const anchorDistSq =
    (point[0] - anchor[0]) ** 2 + (point[1] - anchor[1]) ** 2;
  for (const other of anchors) {
    if (
      other === anchor ||
      (other[0] === anchor[0] && other[1] === anchor[1])
    ) {
      continue;
    }
    const otherDistSq = (point[0] - other[0]) ** 2 + (point[1] - other[1]) ** 2;
    if (otherDistSq <= anchorDistSq) return false;
  }
  return true;
}

// The orthogonal router rounds its points to 0.01, which can move the two
// offsets 0.02 apart, so the break must exceed that to survive the rounding.
const DIAGONAL_TIE_TOLERANCE = 1e-6;
const DIAGONAL_TIE_BREAK = 0.05;

function diagonalTieOffsetX(dx: number, dy: number) {
  // not a diagonal, or a zero-length drag
  if (
    Math.abs(dx) <= DIAGONAL_TIE_TOLERANCE ||
    Math.abs(Math.abs(dx) - Math.abs(dy)) > DIAGONAL_TIE_TOLERANCE
  ) {
    return 0;
  }
  // make the horizontal offset the larger one, keeping its direction
  return Math.sign(dx) * DIAGONAL_TIE_BREAK;
}

function breakDiagonalTie(origin: IVec, point: IVec): IVec {
  const offsetX = diagonalTieOffsetX(
    point[0] - origin[0],
    point[1] - origin[1]
  );
  if (offsetX === 0) return point;
  return [point[0] + offsetX, point[1]];
}

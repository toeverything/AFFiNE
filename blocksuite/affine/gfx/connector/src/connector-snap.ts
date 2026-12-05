import type { IVec } from '@blocksuite/global/gfx';
import { snapPointToAngle } from '@blocksuite/global/gfx';

/**
 * Decides where a connector endpoint should go while it is being dragged.
 *
 * With `shift` held the point is snapped to 15 degree steps around `origin`
 * and `snapped` is true: the caller should treat the result as a free point
 * (no element binding or highlight). `snapped` means "shift is held", so a
 * zero-length drag (`point` equals `origin`) still yields `snapped: true` with
 * the unchanged point. Without `shift` the point is returned as is.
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
  origin: IVec;
  point: IVec;
  shift: boolean;
}): { point: IVec; snapped: boolean } {
  if (!shift) return { point, snapped: false };

  return {
    point: breakDiagonalTie(origin, snapPointToAngle(origin, point)),
    snapped: true,
  };
}

// The orthogonal router rounds its points to 0.01, which can move the two
// offsets 0.02 apart, so the break must exceed that to survive the rounding.
const DIAGONAL_TIE_TOLERANCE = 1e-6;
const DIAGONAL_TIE_BREAK = 0.05;

function breakDiagonalTie(origin: IVec, point: IVec): IVec {
  const dx = point[0] - origin[0];
  const dy = point[1] - origin[1];

  // not a diagonal, or a zero-length drag
  if (
    Math.abs(dx) <= DIAGONAL_TIE_TOLERANCE ||
    Math.abs(Math.abs(dx) - Math.abs(dy)) > DIAGONAL_TIE_TOLERANCE
  ) {
    return point;
  }

  // make the horizontal offset the larger one, keeping its direction
  const horizontal = dx + Math.sign(dx) * DIAGONAL_TIE_BREAK;
  return [origin[0] + horizontal, point[1]];
}

interface ConnectorEndpointSource {
  source: { id?: string; position?: IVec };
  target: { id?: string; position?: IVec };
  absolutePath: readonly IVec[];
}

/**
 * The absolute position of a connector endpoint. A bound endpoint stores a
 * position relative to its element, so the resolved `absolutePath` (first
 * point for the source, last for the target) is used instead; a free endpoint
 * uses its `position`. Returns `fallback` (or undefined) when the position
 * cannot be determined.
 */
export function getConnectorEndpointPoint(
  connector: ConnectorEndpointSource,
  endpoint: 'source' | 'target',
  fallback: IVec
): IVec;
export function getConnectorEndpointPoint(
  connector: ConnectorEndpointSource,
  endpoint: 'source' | 'target'
): IVec | undefined;
export function getConnectorEndpointPoint(
  connector: ConnectorEndpointSource,
  endpoint: 'source' | 'target',
  fallback?: IVec
): IVec | undefined {
  const { id, position } = connector[endpoint];
  if (!id && position) return position;

  const { absolutePath } = connector;
  const point = endpoint === 'source' ? absolutePath[0] : absolutePath.at(-1);
  return point ?? fallback;
}

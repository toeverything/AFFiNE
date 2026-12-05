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

  return { point: snapPointToAngle(origin, point), snapped: true };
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

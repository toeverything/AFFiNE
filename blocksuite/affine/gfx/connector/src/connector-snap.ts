import type { IVec } from '@blocksuite/global/gfx';
import { snapPointToAngle } from '@blocksuite/global/gfx';

/**
 * Decides where a connector endpoint should go while it is being dragged.
 * With shift held the point is snapped to 15 degree steps around `origin`.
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

  const snapped = snapPointToAngle(origin, point);
  // A zero-length drag has no angle, so nothing was snapped.
  return { point: snapped, snapped: snapped !== point };
}

/**
 * The absolute position of a connector's source. A bound source stores a
 * position relative to its element, so the resolved path is used instead.
 */
export function getConnectorSourcePoint(
  connector: {
    source: { id?: string; position?: IVec };
    absolutePath: readonly IVec[];
  },
  fallback: IVec
): IVec {
  const { source, absolutePath } = connector;
  if (!source.id && source.position) return source.position;
  return absolutePath[0] ?? fallback;
}

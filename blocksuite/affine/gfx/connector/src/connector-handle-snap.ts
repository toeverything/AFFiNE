import { type IVec, snapPointToAngle } from '@blocksuite/global/gfx';

export interface HandleDragTarget {
  /** Whether the pointer was angle-snapped; a snapped target is a free point. */
  snapped: boolean;
  position: IVec;
}

/**
 * Resolves where a dragged connector endpoint should go.
 *
 * While shift is held, the pointer is snapped to 15 degree increments around
 * the other endpoint's absolute position. Otherwise the pointer is returned
 * as is, and the caller keeps its regular element-binding behaviour.
 */
export function resolveHandleDragTarget(
  pointer: IVec,
  otherEndpoint: IVec,
  shiftKey: boolean
): HandleDragTarget {
  if (!shiftKey) return { snapped: false, position: pointer };

  return { snapped: true, position: snapPointToAngle(otherEndpoint, pointer) };
}

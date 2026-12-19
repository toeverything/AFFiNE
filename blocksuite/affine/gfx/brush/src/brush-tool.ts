import {
  CanvasElementType,
  EdgelessCRUDIdentifier,
} from '@blocksuite/affine-block-surface';
import type { BrushElementModel } from '@blocksuite/affine-model';
import { TelemetryProvider } from '@blocksuite/affine-shared/services';
import type { IVec } from '@blocksuite/global/gfx';
import type { PointerEventState } from '@blocksuite/std';
import { BaseTool } from '@blocksuite/std/gfx';

export class BrushTool extends BaseTool {
  static BRUSH_POP_GAP = 20;

  static override toolName: string = 'brush';

  private _draggingElement: BrushElementModel | null = null;

  private _draggingElementId: string | null = null;

  private _lastPoint: IVec | null = null;

  private _lastPopLength = 0;

  private readonly _pressureSupportedPointerIds = new Set<number>();

  private _straightLineType: 'horizontal' | 'vertical' | null = null;

  protected _draggingPathPoints: number[][] | null = null;

  protected _draggingPathPressures: number[] | null = null;

  private _getStraightLineType(currentPoint: IVec) {
    const lastPoint = this._lastPoint;
    if (!lastPoint) return null;

    // check angle to determine if the line is horizontal or vertical
    const dx = currentPoint[0] - lastPoint[0];
    const dy = currentPoint[1] - lastPoint[1];
    const absAngleRadius = Math.abs(Math.atan2(dy, dx));
    return absAngleRadius < Math.PI / 4 || absAngleRadius > 3 * (Math.PI / 4)
      ? 'horizontal'
      : 'vertical';
  }

  private _tryGetPressurePoints(
    e: PointerEventState,
    pressure = e.pressure
  ): number[][] {
    if (!this._draggingPathPressures) {
      return [];
    }
    const pressures = [...this._draggingPathPressures, pressure];
    this._draggingPathPressures = pressures;

    // we do not use the `e.raw.pointerType` to detect because it is not reliable,
    // such as some digital pens do not support pressure even thought the `e.raw.pointerType` is equal to `'pen'`
    const pointerId = e.raw.pointerId;
    const pressureChanged = pressures.some(
      pressure => pressure !== pressures[0]
    );

    if (pressureChanged) {
      this._pressureSupportedPointerIds.add(pointerId);
    }

    const points = this._draggingPathPoints;
    if (!points) {
      return [];
    }
    if (this._pressureSupportedPointerIds.has(pointerId)) {
      return points.map(([x, y], i) => [x, y, pressures[i]]);
    } else {
      return points;
    }
  }

  /**
   * Append a sample to the stroke that is currently being drawn.
   *
   * @param pressure the pressure of the sample; defaults to `e.pressure`, but
   * the caller may override it when `e` does not carry a usable value.
   * @returns whether a point was actually appended.
   */
  private _addPoint(e: PointerEventState, pressure = e.pressure): boolean {
    if (
      !this.gfx.surface ||
      !this._draggingElement ||
      !this._draggingPathPoints ||
      !this._draggingPathPressures
    ) {
      return false;
    }

    let pointX = e.point.x;
    let pointY = e.point.y;
    const holdingShiftKey = e.keys.shift || this.gfx.keyboard.shiftKey$.peek();
    if (holdingShiftKey) {
      if (!this._straightLineType) {
        this._straightLineType = this._getStraightLineType([pointX, pointY]);
      }

      if (this._straightLineType === 'horizontal') {
        pointY = this._lastPoint?.[1] ?? pointY;
      } else if (this._straightLineType === 'vertical') {
        pointX = this._lastPoint?.[0] ?? pointX;
      }
    } else if (this._straightLineType) {
      this._straightLineType = null;
    }

    const [modelX, modelY] = this.gfx.viewport.toModelCoord(pointX, pointY);

    // Refresh the view-space cursor even if this sample turns out to be a
    // duplicate: after a mid-stroke pan, the last model point sits at new
    // view coordinates, and `_lastPoint` drives Shift-snapping and the
    // straight-line angle for the next sample.
    this._lastPoint = [pointX, pointY];

    // The release usually sits on top of the last move. `points` and
    // `pressures` are index aligned, so a rejected sample must not be pushed
    // into either of them. A sample that only changes pressure is still
    // meaningful — it is what flips the stroke onto the real-pressure path —
    // so a sample is dropped only when its position *and* pressure are
    // unchanged.
    //
    // Compare in model coordinates, not view coordinates: the viewport can
    // pan or zoom mid-stroke (e.g. via wheel), after which the same view
    // position — notably the one Shift-snapping reuses from `_lastPoint` —
    // maps to a different model position that must be recorded.
    const lastModelPoint = this._draggingPathPoints.at(-1);
    if (
      lastModelPoint?.[0] === modelX &&
      lastModelPoint?.[1] === modelY &&
      this._draggingPathPressures.at(-1) === pressure
    ) {
      return false;
    }

    this._draggingPathPoints = [...this._draggingPathPoints, [modelX, modelY]];

    this.gfx.updateElement(this._draggingElement, {
      points: this._tryGetPressurePoints(e, pressure),
    });

    return true;
  }

  override dragEnd(e: PointerEventState) {
    if (this._draggingElement) {
      const { _draggingElement } = this;

      // The last `pointermove` can be a frame behind the release, so the
      // position carried by `pointerup` closes the stroke where the pen
      // actually left the surface. A `pointercancel` carries the last known
      // position and is treated the same way.
      //
      // The forced `dragEnd` issued from the next `dragStart` (see
      // `ToolController`) instead carries a `pointerdown`; appending that one
      // would drag a stray point to the new stroke's origin.
      if (e.raw.type === 'pointerup' || e.raw.type === 'pointercancel') {
        // `pointerup` reports a pressure of `0` for pens and mice alike.
        // Reusing the last recorded pressure keeps the sample index aligned
        // and, more importantly, keeps `pressureChanged` from flipping for a
        // device that reported a constant pressure all along — which would
        // re-render the whole stroke through the real-pressure path.
        const pressures = this._draggingPathPressures;
        const lastPressure = pressures
          ? pressures[pressures.length - 1]
          : undefined;
        this._addPoint(e, lastPressure ?? e.pressure);
      }

      this.doc.withoutTransact(() => {
        _draggingElement.pop('points');
        _draggingElement.pop('xywh');
      });
    }
    this._draggingElement = null;
    this._draggingElementId = null;
    this._draggingPathPoints = null;
    this._draggingPathPressures = null;
    this._lastPoint = null;
    this._straightLineType = null;
    this.doc.captureSync();
  }

  override dragMove(e: PointerEventState) {
    if (
      !this._draggingElementId ||
      !this._draggingElement ||
      !this.gfx.surface ||
      !this._draggingPathPoints
    )
      return;

    this._addPoint(e);

    if (
      this._lastPopLength + BrushTool.BRUSH_POP_GAP <
      this._draggingElement!.points.length
    ) {
      this._lastPopLength = this._draggingElement!.points.length;
      this.doc.withoutTransact(() => {
        this._draggingElement!.pop('points');
        this._draggingElement!.pop('xywh');
      });

      this._draggingElement!.stash('points');
      this._draggingElement!.stash('xywh');
    }
  }

  override dragStart(e: PointerEventState) {
    if (!this.gfx.surface) {
      return;
    }

    this.doc.captureSync();

    const { viewport } = this.gfx;

    // create a shape block when drag start
    const [modelX, modelY] = viewport.toModelCoord(e.point.x, e.point.y);
    const points = [[modelX, modelY]];
    const id = this.gfx.surface.addElement({
      type: CanvasElementType.BRUSH,
      points,
    });

    const element = this.gfx.getElementById(id) as BrushElementModel;

    element.stash('points');
    element.stash('xywh');

    this._lastPoint = [e.point.x, e.point.y];
    this._draggingElementId = id;
    this._draggingElement = element;
    this._draggingPathPoints = points;
    this._draggingPathPressures = [e.pressure];
    this._lastPopLength = 0;
  }

  override click(e: PointerEventState) {
    this.doc.captureSync();

    const [modelX, modelY] = this.gfx.viewport.toModelCoord(
      e.point.x,
      e.point.y
    );

    const points = this._pressureSupportedPointerIds.has(e.raw.pointerId)
      ? [[modelX, modelY, e.pressure]]
      : [[modelX, modelY]];

    const crud = this.std.get(EdgelessCRUDIdentifier);
    crud.addElement(CanvasElementType.BRUSH, {
      points,
    });
  }

  override activate() {
    this.std.getOptional(TelemetryProvider)?.track('EdgelessToolPicked', {
      page: 'whiteboard editor',
      module: 'global toolbar',
      segment: 'global toolbar',
      control: 'drawing',
      type: CanvasElementType.BRUSH,
    });
  }
}

export type Position = [number, number];
export type Placement = { x: number; y: number; width: number; height: number };
export type CanvasViewport = {
  left: number;
  top: number;
  zoom: number;
  viewScale?: number;
  toModelCoordFromClientCoord(point: Position): Position;
  toViewCoord(x: number, y: number): Position;
  viewportUpdated: {
    subscribe(callback: () => void): { unsubscribe(): void };
  };
};

export function positionCanvasCard(
  layer: HTMLElement,
  card: HTMLElement,
  viewport: CanvasViewport,
  placement: Placement
) {
  const bounds = layer.getBoundingClientRect();
  const [x, y] = viewport.toViewCoord(placement.x, placement.y);
  const scale = viewport.zoom * (viewport.viewScale ?? 1);
  card.style.width = `${placement.width}px`;
  card.style.height = `${placement.height}px`;
  card.style.transform = `translate(${x + viewport.left - bounds.left}px, ${y + viewport.top - bounds.top}px) scale(${scale})`;
}

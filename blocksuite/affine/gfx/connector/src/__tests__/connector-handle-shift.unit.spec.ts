import { DisposableGroup } from '@blocksuite/global/disposable';
import { type IVec, PointLocation } from '@blocksuite/global/gfx';
import { describe, expect, test, vi } from 'vitest';

import { EdgelessConnectorHandle } from '../components/connector-handle';

describe('EdgelessConnectorHandle shift snapping', () => {
  test('reads the opposite endpoint position on each pointermove when shift is held', () => {
    let elementX = 0;
    const element = {
      id: 'source-shape',
      getRelativePointLocation(position: IVec) {
        return new PointLocation([
          elementX + position[0] * 100,
          position[1] * 100,
        ]);
      },
    };
    const connector: any = {
      source: { id: element.id, position: [0, 0] as IVec },
      target: { position: [100, 0] as IVec },
    };
    const disposables = new DisposableGroup();
    const handle = Object.create(EdgelessConnectorHandle.prototype);
    Object.defineProperties(handle, {
      _disposables: { value: disposables, writable: true },
      connector: { value: connector },
      gfx: {
        value: {
          getElementById: (id: string) => (id === element.id ? element : null),
          viewport: {
            toModelCoordFromClientCoord: ([x, y]: IVec): IVec => [x, y],
          },
        },
      },
      slots: { value: { elementResizeEnd: { next: vi.fn() } } },
      connectionOverlay: {
        value: {
          clear: vi.fn(),
          renderConnector: vi.fn((point: IVec) => ({ position: point })),
        },
      },
      requestUpdate: { value: vi.fn() },
    });

    handle._capPointerDown(
      { stopPropagation: vi.fn() } as unknown as PointerEvent,
      'target'
    );

    // Move the opposite bound element during the drag, simulating a remote edit.
    elementX = 200;

    const moveEvent = new Event('pointermove') as PointerEvent;
    Object.defineProperties(moveEvent, {
      x: { value: 300 },
      y: { value: 5 },
      shiftKey: { value: true },
    });
    document.dispatchEvent(moveEvent);

    expect(connector.target.position[0]).toBeCloseTo(
      200 + Math.hypot(100, 5),
      6
    );
    expect(connector.target.position[1]).toBeCloseTo(0, 6);

    disposables.dispose();
  });
});

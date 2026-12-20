import { ConnectorMode } from '@blocksuite/affine-model';
import { describe, expect, test } from 'vitest';

import { ConnectorPathGenerator } from '../connector-manager';
import { resolveConnectorDragPoint } from '../connector-snap';

/** Describes the shape of the path generated for a free-to-free connector. */
function pathShape(
  mode: ConnectorMode.Curve | ConnectorMode.Orthogonal,
  origin: number[],
  end: number[]
) {
  const connector: any = {
    mode,
    source: { position: origin },
    target: { position: end },
    xywh: '',
    path: [],
    updatingPath: false,
  };
  ConnectorPathGenerator.updatePath(connector, null);
  const path = connector.path;

  if (mode === ConnectorMode.Curve) {
    const [outX, outY] = path[0].out;
    return `curve:${Math.abs(outX) > Math.abs(outY) ? 'horizontal' : 'vertical'}`;
  }

  const horizontalFirst =
    Math.abs(path[1][0] - path[0][0]) > Math.abs(path[1][1] - path[0][1]);
  return `orthogonal:${path.length}:${horizontalFirst ? 'horizontal' : 'vertical'}`;
}

// deterministic pseudo random numbers in [0, 1)
function createRandom(seed: number) {
  return () => (seed = (seed * 16807) % 2147483647) / 2147483647;
}

describe('shift-snapped connector paths are stable', () => {
  // dragging along a line while the pointer jitters must not change the shape
  // of the generated path, otherwise the connector flickers while dragging.
  const angles = [0, 30, 45, 90, 135, 180, -45, -90, -135];

  for (const mode of [ConnectorMode.Curve, ConnectorMode.Orthogonal] as const) {
    for (const angle of angles) {
      test(`mode ${mode} at ${angle} degrees`, () => {
        const random = createRandom(1);
        const shapes = new Set<string>();

        for (let i = 0; i < 400; i++) {
          const origin = [random() * 2000 - 1000, random() * 2000 - 1000];
          const radius = 20 + random() * 400;
          const jitter = (random() - 0.5) * 0.2;
          const radian = (angle * Math.PI) / 180 + jitter;
          const { point } = resolveConnectorDragPoint({
            origin: [origin[0], origin[1]],
            point: [
              origin[0] + radius * Math.cos(radian),
              origin[1] + radius * Math.sin(radian),
            ],
            shift: true,
          });
          shapes.add(pathShape(mode, origin, point));
        }

        expect([...shapes]).toHaveLength(1);
      });
    }
  }
});

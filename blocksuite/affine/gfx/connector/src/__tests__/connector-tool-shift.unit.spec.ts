import { describe, expect, test, vi } from 'vitest';

import { ConnectorTool } from '../connector-tool';

// `ConnectorToolMode` is private to the tool: Dragging is 0, Quick is 1
const DRAGGING = 0;
const QUICK = 1;

function createTool(mode: number) {
  const tool: any = Object.create(ConnectorTool.prototype);
  tool._mode = mode;
  tool.findTargetByPoint = vi.fn();
  return tool as {
    dragMove: (e: any) => void;
    findTargetByPoint: ReturnType<typeof vi.fn>;
  };
}

describe('ConnectorTool.dragMove shift handling', () => {
  test('passes shift on while dragging a new connector', () => {
    const tool = createTool(DRAGGING);

    tool.dragMove({ x: 1, y: 2, keys: { shift: true } });

    expect(tool.findTargetByPoint).toHaveBeenCalledWith([1, 2], true);
  });

  test('does not pass shift on without it', () => {
    const tool = createTool(DRAGGING);

    tool.dragMove({ x: 1, y: 2, keys: { shift: false } });

    expect(tool.findTargetByPoint).toHaveBeenCalledWith([1, 2], false);
  });

  test('ignores shift in quick connect mode, which keeps binding to shapes', () => {
    const tool = createTool(QUICK);

    tool.dragMove({ x: 1, y: 2, keys: { shift: true } });

    expect(tool.findTargetByPoint).toHaveBeenCalledWith([1, 2], false);
  });
});

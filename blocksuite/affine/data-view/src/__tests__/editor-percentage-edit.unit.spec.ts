import { beforeAll, describe, expect, it, vi } from 'vitest';

vi.mock('../core/property/index.js', () => ({
  BaseCellRenderer: class extends HTMLElement {
    get renderRoot() {
      return this;
    }
  },
}));
vi.mock('../core/property/renderer.js', () => ({
  createFromBaseCellRenderer: vi.fn(),
}));
vi.mock('../core/utils/uni-icon.js', () => ({ createIcon: vi.fn() }));
vi.mock('../property-presets/number/cell-renderer-css.js', () => ({
  numberInputStyle: '',
  numberStyle: '',
}));

import { NumberCell } from '../property-presets/number/cell-renderer.js';
import { formatNumber } from '../property-presets/number/utils/formatter.js';

describe('editing percentage cells', () => {
  beforeAll(() => {
    customElements.define('test-percentage-number-cell', NumberCell);
  });

  it.each([0.5, -0.25, 1.25])(
    'keeps the stored fraction %s when leaving edit mode',
    value => {
      const cell = document.createElement(
        'test-percentage-number-cell'
      ) as NumberCell;
      const input = document.createElement('input');
      input.value = formatNumber(value, 'percent', 2);
      cell.append(input);
      Object.defineProperty(cell, 'property', {
        value: { data$: { value: { format: 'percent', decimal: 2 } } },
      });
      const setValue = vi.fn();
      Object.defineProperty(cell, 'valueSetNextTick', { value: setValue });
      cell.beforeExitEditingMode();
      expect(setValue).toHaveBeenCalledWith(value);
      expect(input.value).toBe(formatNumber(value, 'percent', 2));
    }
  );

  it('keeps ordinary numeric input at its original scale', () => {
    const cell = document.createElement(
      'test-percentage-number-cell'
    ) as NumberCell;
    const input = document.createElement('input');
    input.value = '50';
    cell.append(input);
    Object.defineProperty(cell, 'property', {
      value: { data$: { value: { format: 'number', decimal: 0 } } },
    });
    const setValue = vi.fn();
    Object.defineProperty(cell, 'valueSetNextTick', { value: setValue });
    cell.beforeExitEditingMode();
    expect(setValue).toHaveBeenCalledWith(50);
  });
});

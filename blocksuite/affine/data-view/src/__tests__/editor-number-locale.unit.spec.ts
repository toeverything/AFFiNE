import { describe, expect, it, vi } from 'vitest';

import { numberPropertyModelConfig } from '../property-presets/number/define.js';
import { parseNumber } from '../property-presets/number/utils/formatter.js';

describe('localized number input', () => {
  it.each([
    ['1.234,56', 1234.56],
    ['-1.234.567,89', -1234567.89],
    ['1.234,56e2', 123456],
    ['1.234,56 €', 1234.56],
  ])('parses decimal commas after grouping dots in %s', (input, expected) => {
    expect(parseNumber(input, ',')).toBe(expected);
  });

  it.each([
    ['1,234.56', '.', 1234.56],
    ['123,45', ',', 123.45],
    ['123.45', '.', 123.45],
    ['1 234,56', ',', 1234.56],
    ['1.5', ',', 1.5],
    ['1.234.567', ',', 1234567],
  ])('keeps existing input conventions for %s', (input, decimal, expected) => {
    expect(parseNumber(input, decimal)).toBe(expected);
  });

  it('round-trips rawValue strings under a decimal-comma locale', () => {
    const spy = vi.spyOn(navigator, 'language', 'get').mockReturnValue('de-DE');
    try {
      const base = {
        data: { decimal: 0, format: 'number' as const },
        dataSource: undefined as never,
      };
      const str = numberPropertyModelConfig.config.rawValue.toString({
        ...base,
        value: 1.5,
      });
      expect(
        numberPropertyModelConfig.config.rawValue.fromString({
          ...base,
          value: str,
        }).value
      ).toBe(1.5);
    } finally {
      spy.mockRestore();
    }
  });
});

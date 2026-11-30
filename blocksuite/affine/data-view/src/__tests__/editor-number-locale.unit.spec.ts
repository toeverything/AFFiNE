import { describe, expect, it } from 'vitest';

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
  ])('keeps existing input conventions for %s', (input, decimal, expected) => {
    expect(parseNumber(input, decimal)).toBe(expected);
  });
});

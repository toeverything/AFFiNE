import { describe, expect, it } from 'vitest';

import { Compare, compareList } from '../core/sort/eval.js';

const compareParts = (a: string | null, b: string | null) => {
  if (a === b) {
    return 0;
  }
  return String(a) < String(b) ? -1 : 1;
};

describe('compareList', () => {
  it('sorts a prefix value before the longer value it prefixes', () => {
    expect(
      compareList(['1', '2'], ['1', '2', '3'], compareParts)
    ).toBeLessThan(0);
    expect(
      compareList(['1', '2', '3'], ['1', '2'], compareParts)
    ).toBeGreaterThan(0);
  });

  it('returns 0 for equal values', () => {
    expect(compareList(['1', '2'], ['1', '2'], compareParts)).toBe(0);
  });

  it('skips parts that are null on both sides', () => {
    expect(compareList([null, '1'], [null, '2'], compareParts)).toBeLessThan(0);
    expect(compareList([null], [null], compareParts)).toBe(0);
  });

  it('sorts a null part after a non-null part', () => {
    expect(compareList([null], ['1'], compareParts)).toBe(Compare.GT);
    expect(compareList(['1'], [null], compareParts)).toBe(Compare.LT);
  });
});

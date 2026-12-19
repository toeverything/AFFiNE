import { describe, expect, it } from 'vitest';

import { t } from '../core/logical/index.js';
import type { TypeInstance } from '../core/logical/type.js';
import { evalSort } from '../core/sort/eval.js';
import type { Row, SingleView } from '../core/view-manager/index.js';

const row = (rowId: string) => ({ rowId }) as Row;

const comparator = (type: TypeInstance, a: unknown, b: unknown) => {
  const values: Record<string, Record<string, unknown>> = {
    a: { primary: a, secondary: 2 },
    b: { primary: b, secondary: 1 },
  };
  const view = {
    propertyGetOrCreate: (name: string) => ({
      dataType$: { value: name === 'primary' ? type : t.number.instance() },
    }),
    cellGetOrCreate: (rowId: string, name: string) => ({
      jsonValue$: { value: values[rowId]?.[name] },
    }),
  } as unknown as SingleView;
  return evalSort(
    {
      sortBy: ['primary', 'secondary'].map(name => ({
        ref: { type: 'ref' as const, name },
        desc: false,
      })),
      manuallySort: [],
    },
    view
  )!;
};

describe('database sort ties', () => {
  it.each([
    ['number', t.number.instance()],
    ['date', t.date.instance()],
    ['tag', t.tag.instance()],
    ['array', t.array.instance(t.string.instance())],
    ['unknown', t.unknown.instance()],
  ])('sorts rows with equal empty %s cells by the next property', (_, type) => {
    const compare = comparator(type, undefined, undefined);
    expect(compare(row('a'), row('b'))).toBeGreaterThan(0);
    expect(compare(row('b'), row('a'))).toBeLessThan(0);
  });

  it('sorts dotted string prefixes before their longer values', () => {
    const compare = comparator(t.string.instance(), '1', '1.2');
    expect(compare(row('a'), row('b'))).toBeLessThan(0);
    expect(compare(row('b'), row('a'))).toBeGreaterThan(0);
  });

  it('sorts array prefixes before their longer values', () => {
    const compare = comparator(
      t.array.instance(t.string.instance()),
      ['a'],
      ['a', 'b']
    );
    expect(compare(row('a'), row('b'))).toBeLessThan(0);
    expect(compare(row('b'), row('a'))).toBeGreaterThan(0);
  });

  it('keeps zero as a real unknown-type value', () => {
    const compare = comparator(t.unknown.instance(), 0, 1);
    expect(compare(row('a'), row('b'))).toBeLessThan(0);
  });
});

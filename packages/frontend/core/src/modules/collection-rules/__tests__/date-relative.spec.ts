import { BehaviorSubject } from 'rxjs';
import { afterEach, describe, expect, test, vi } from 'vitest';

import { basicDateFilter } from '../impls/filters/date';

vi.mock('@toeverything/infra', () => ({ Service: class {} }));

describe('relative collection date filters', () => {
  afterEach(() => vi.useRealTimers());

  test('recomputes this-month after midnight when documents change', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 0, 31, 23, 59));
    const documents = new Map([
      ['january', '2026-01-31'],
      ['february', '2026-02-01'],
    ]);
    const values = new BehaviorSubject(documents);
    const results: string[][] = [];
    const subscription = values
      .pipe(
        basicDateFilter({
          type: 'property',
          key: 'date',
          method: 'this-month',
          value: '',
        })
      )
      .subscribe(result => results.push([...result]));
    expect(results.at(-1)).toContain('january');

    vi.setSystemTime(new Date(2026, 1, 1, 0, 1));
    values.next(new Map(documents));
    expect(results.at(-1)).toEqual(['february']);
    subscription.unsubscribe();
  });
});

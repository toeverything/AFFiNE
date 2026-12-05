import { firstValueFrom, of } from 'rxjs';
import { afterEach, describe, expect, test, vi } from 'vitest';

import { basicDateFilter } from '../impls/filters/date';

vi.mock('@toeverything/infra', () => ({ Service: class {} }));

describe('this-quarter collection date filter', () => {
  afterEach(() => vi.useRealTimers());

  test.each([
    [0, '2026-01-01', '2025-12-31'],
    [4, '2026-04-01', '2026-03-31'],
    [8, '2026-07-01', '2026-06-30'],
    [11, '2026-10-01', '2026-09-30'],
  ])(
    'uses the calendar quarter in month %s',
    async (month, firstDay, previousQuarter) => {
      vi.useFakeTimers();
      vi.setSystemTime(new Date(2026, month, 15, 12));
      const result = await firstValueFrom(
        of(
          new Map([
            ['quarter-start', firstDay],
            ['previous-quarter', previousQuarter],
          ])
        ).pipe(
          basicDateFilter({
            type: 'property',
            key: 'date',
            method: 'this-quarter',
            value: '',
          })
        )
      );
      expect([...result]).toEqual(['quarter-start']);
    }
  );
});

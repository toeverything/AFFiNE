import { describe, expect, it } from 'vitest';

import { datePropertyModelConfig } from '../property-presets/date/define.js';

const config = datePropertyModelConfig.config;

describe('database date values', () => {
  it.each(['', 'not a date', '2026-02-30'])(
    'clears invalid date input %s',
    value => {
      const result = config.rawValue.fromString({
        value,
        data: {},
        dataSource: undefined as never,
      });
      expect(result.value).toBeNull();
      expect(config.rawValue.schema.safeParse(result.value).success).toBe(true);
      expect(
        config.rawValue.toString({ value: result.value as null, data: {} })
      ).toBe('');
    }
  );

  it('marks an unset date as empty and keeps the Unix epoch nonempty', () => {
    const isEmpty = (value: number | null) =>
      config.jsonValue.isEmpty({
        value,
        dataSource: undefined as never,
      });
    expect(isEmpty(null)).toBe(true);
    expect(isEmpty(0)).toBe(false);
  });

  it('round trips valid dates', () => {
    const result = config.rawValue.fromString({
      value: '2026-02-28',
      data: {},
      dataSource: undefined as never,
    });
    expect(
      config.rawValue.toString({ value: result.value as number, data: {} })
    ).toBe('2026-02-28');
  });
});

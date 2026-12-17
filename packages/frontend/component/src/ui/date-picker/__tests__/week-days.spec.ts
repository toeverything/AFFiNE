import { describe, expect, test } from 'vitest';

import { getWeekDayLabels } from '../week-days';

describe('getWeekDayLabels', () => {
  test('splits and trims the translated short labels', () => {
    expect(getWeekDayLabels('Nd, Pn, Wt, Śr, Cz, Pt, So', 'pl').short).toEqual([
      'Nd',
      'Pn',
      'Wt',
      'Śr',
      'Cz',
      'Pt',
      'So',
    ]);
  });

  test('accepts the Arabic comma', () => {
    expect(getWeekDayLabels('أ،إث،ث،أر،خ،ج،س', 'ar').short).toHaveLength(7);
  });

  test.each([
    ['zh-Hans', '周日,周一,周二,周三,周四,周五,周六'],
    ['ca', 'Dg,Dl,Dm,Dc,Dj,Dv,Ds'],
  ])('narrow labels tell %s week days apart', (language, weekDays) => {
    const { narrow } = getWeekDayLabels(weekDays, language);
    expect(narrow).toHaveLength(7);
    expect(new Set(narrow).size).toBe(7);
  });

  test('narrow labels are Sunday-first', () => {
    expect(getWeekDayLabels('Su,Mo,Tu,We,Th,Fr,Sa', 'en').narrow).toEqual([
      'S',
      'M',
      'T',
      'W',
      'T',
      'F',
      'S',
    ]);
  });
});

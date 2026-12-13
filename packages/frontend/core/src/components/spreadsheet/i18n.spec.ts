import { getOrCreateI18n, I18n } from '@affine/i18n';
import { afterEach, describe, expect, it } from 'vitest';

import { chartTypes } from './chart-model';
import { chartSourceNames } from './chart-source-form';
import { formulaCompletions, sheetCalculator } from './model';

describe('spreadsheet language', () => {
  const i18n = getOrCreateI18n();
  afterEach(async () => {
    await i18n.changeLanguage('en');
  });
  it('resolves chart labels, hints and template parameters in the current locale', async () => {
    await i18n.changeLanguage('fr');
    expect(chartTypes.line).toBe('Courbe');
    expect(chartSourceNames.sheet).toBe('Lié au tableur');
    expect(formulaCompletions('=SO', 3)[0].label).toBe(
      'Additionner les valeurs'
    );
    expect(
      I18n['com.affine.spreadsheet.chart.series-x-index']({ index: '2' })
    ).toBe('Plage X de la série 2');
    await i18n.changeLanguage('en');
    expect(chartTypes.line).toBe('Line');
    expect(chartSourceNames.sheet).toBe('Linked to spreadsheet');
    expect(formulaCompletions('=SU', 3)[0].label).toBe('Add values');
    expect(
      I18n['com.affine.spreadsheet.chart.series-x-index']({ index: '2' })
    ).toBe('Series 2 X range');
  });
  it('preserves existing formulas and falls back to English for untranslated labels', async () => {
    const cells = new Map([
      ['A1', 'VRAI'],
      ['A2', 'FAUX'],
      ['B1', '=COUNTIF(A1:A2;TRUE)'],
      ['B2', '=SOMME(B1;1)'],
    ]);
    for (const locale of ['en', 'fr', 'de']) {
      await i18n.changeLanguage(locale);
      const calculate = sheetCalculator(key => cells.get(key));
      expect(calculate('B2')).toBe('2');
    }
    expect(chartSourceNames.own).toBe('Chart’s own data');
  });
});

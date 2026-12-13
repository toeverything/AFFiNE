import { I18n } from '@affine/i18n';
export const formulaLibrary = {
  SOMME: {
    alias: 'SUM',
    get label() {
      return I18n['com.affine.spreadsheet.formula.sum']();
    },
  },
  MOYENNE: {
    alias: 'AVERAGE',
    get label() {
      return I18n['com.affine.spreadsheet.formula.average']();
    },
  },
  MIN: {
    alias: 'MIN',
    get label() {
      return I18n['com.affine.spreadsheet.formula.min']();
    },
  },
  MAX: {
    alias: 'MAX',
    get label() {
      return I18n['com.affine.spreadsheet.formula.max']();
    },
  },
  NB: {
    alias: 'COUNT',
    get label() {
      return I18n['com.affine.spreadsheet.formula.count']();
    },
  },
  NBVAL: {
    alias: 'COUNTA',
    get label() {
      return I18n['com.affine.spreadsheet.formula.counta']();
    },
  },
  'NB.SI': {
    alias: 'COUNTIF',
    get label() {
      return I18n['com.affine.spreadsheet.formula.countif']();
    },
  },
  'SOMME.SI': {
    alias: 'SUMIF',
    get label() {
      return I18n['com.affine.spreadsheet.formula.sumif']();
    },
  },
  SI: {
    alias: 'IF',
    get label() {
      return I18n['com.affine.spreadsheet.formula.if']();
    },
  },
  SIERREUR: {
    alias: 'IFERROR',
    get label() {
      return I18n['com.affine.spreadsheet.formula.iferror']();
    },
  },
  ET: {
    alias: 'AND',
    get label() {
      return I18n['com.affine.spreadsheet.formula.and']();
    },
  },
  OU: {
    alias: 'OR',
    get label() {
      return I18n['com.affine.spreadsheet.formula.or']();
    },
  },
  ARRONDI: {
    alias: 'ROUND',
    get label() {
      return I18n['com.affine.spreadsheet.formula.round']();
    },
  },
  ABS: {
    alias: 'ABS',
    get label() {
      return I18n['com.affine.spreadsheet.formula.abs']();
    },
  },
  CONCAT: {
    alias: 'CONCATENATE',
    get label() {
      return I18n['com.affine.spreadsheet.formula.concat']();
    },
  },
} as const;

export type FormulaName = keyof typeof formulaLibrary;

export const formulaNames = new Map<string, FormulaName>(
  (Object.keys(formulaLibrary) as FormulaName[]).flatMap(name => [
    [name, name] as const,
    [formulaLibrary[name].alias, name] as const,
  ])
);

import { describe, expect, it } from 'vitest';
import { Doc } from 'yjs';

import { importSpreadsheetCsv, isSparseExport } from './csv';
import { sheetMap } from './model';

describe('spreadsheet CSV import', () => {
  it('requires a recognized file name and header for address-based imports', () => {
    expect(
      isSparseExport('Spreadsheet-cells (2).csv', '\ufeffCell;Value\r\nB2;42')
    ).toBe(true);
    expect(isSparseExport('data.csv', 'Cell;Value\nB2;42')).toBe(false);
    expect(isSparseExport('Spreadsheet-cells.csv', 'Team;Total\nA;42')).toBe(
      false
    );
  });

  it('rejects an invalid final address without writing any earlier rows', () => {
    const doc = new Doc();
    try {
      const map = sheetMap({ doc: { yDoc: doc } });
      map.set('B2', 'original');
      expect(() =>
        importSpreadsheetCsv(map, 'Cell;Value\nB2;42\nXFE1;5', true)
      ).toThrow();
      expect(map.get('B2')).toBe('original');
    } finally {
      doc.destroy();
    }
  });

  it('reads quoted delimiters, newlines and a BOM', () => {
    const doc = new Doc();
    const map = sheetMap({ doc: { yDoc: doc } });
    try {
      expect(
        importSpreadsheetCsv(
          map,
          '\ufeffNom;Description\r\n"Fév;Mars";"A ""B""\nC"'
        )
      ).toBe(4);
      expect(map.get('A2')).toBe('Fév;Mars');
      expect(map.get('B2')).toBe('A "B"\nC');
      expect(() => importSpreadsheetCsv(map, 'Nom,\n"unfinished')).toThrow();
      expect(map.get('A1')).toBe('Nom');
    } finally {
      doc.destroy();
    }
  });

  it.each(['Cellule;Valeur', 'Cell;Value'])(
    'imports a sparse %s file at its original coordinates',
    header => {
      const doc = new Doc();
      const map = sheetMap({ doc: { yDoc: doc } });
      try {
        expect(
          importSpreadsheetCsv(map, header + '\nXFD1048576;"Février"', true)
        ).toBe(1);
        expect(map.get('XFD1048576')).toBe('Février');
        expect(map.has('A1')).toBe(false);
      } finally {
        doc.destroy();
      }
    }
  );
});

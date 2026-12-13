import { describe, expect, it, vi } from 'vitest';
import { applyUpdate, Doc, encodeStateAsUpdate } from 'yjs';

import {
  address,
  calculateSheet,
  coordinates,
  defaultViewKey,
  setSheetOpen,
  sheetCalculator,
  sheetIsOpen,
  sheetMap,
  subscribeToSheet,
} from './model';

describe('spreadsheet', () => {
  it('calculates references, French decimals and rectangular ranges', () => {
    const cells = new Map([
      ['A1', '2,5'],
      ['A2', '4'],
      ['B1', '=A1*A2'],
      ['B2', '=SOMME(A1:B1;A2)'],
      ['B3', '=MOYENNE(A1:A2)'],
      ['C1', '=-(B1+2)/4'],
    ]);
    const result = sheetCalculator(cell => cells.get(cell));
    expect(result('B1')).toBe('10');
    expect(result('B2')).toBe('16.5');
    expect(result('B3')).toBe('3.25');
    expect(result('C1')).toBe('-3');
  });

  it('evaluates conditional, text and rounding functions with French and English names', () => {
    const cells = new Map([
      ['A1', 'VRAI'],
      ['A2', 'FAUX'],
      ['A3', '3'],
      ['A4', 'À lancer'],
      ['B1', '17,35'],
      ['B2', '200'],
      ['B3', '21'],
      ['C1', '=SI(ET(A1;B1>=10);CONCAT("Prêt ";ARRONDI(B1;1));1/0)'],
      ['C2', '=IFERROR(B2/0;"À revoir")'],
      ['C3', '=NB.SI(A1:A4;VRAI)'],
      ['C4', '=SOMME.SI(A1:A4;VRAI;B1:B4)'],
      ['C5', '=COUNTIF(A1:A4;">2")'],
      ['C6', '=NBVAL(A1:A5)'],
      ['C7', '=CONCAT("Elle dit ""oui""";" !")'],
      ['C8', '=SI(A2;C8;ABS(-4))'],
      ['C9', '=NB.SI(XFD1:XFD1048576;"")'],
    ]);
    const result = sheetCalculator(
      cell => cells.get(cell),
      () => cells.keys()
    );
    expect(Array.from({ length: 9 }, (_, i) => result(`C${i + 1}`))).toEqual([
      'Prêt 17.4',
      'À revoir',
      '1',
      '17.35',
      '1',
      '4',
      'Elle dit "oui" !',
      '4',
      '1048576',
    ]);
  });
  it('counts text and logical results separately from numeric aggregates', () => {
    const cells = new Map([
      ['A1', '3'],
      ['A2', 'pending'],
      ['A3', '=1=1'],
      ['A4', '7'],
      ['B1', '=COUNT(A1:A5)'],
      ['B2', '=COUNTA(A1:A5)'],
      ['B3', '=AVERAGE(A1:A5)'],
      ['B4', '=COUNTIF(A1:A5;">2")'],
    ]);
    const result = sheetCalculator(cell => cells.get(cell));
    expect(result('B1')).toBe('2');
    expect(result('B2')).toBe('4');
    expect(result('B3')).toBe('5');
    expect(result('B4')).toBe('2');
  });

  it('matches SUMIF cells by offset across different rows and columns', () => {
    const cells = new Map([
      ['A1', 'yes'],
      ['A2', 'no'],
      ['A3', 'yes'],
      ['D5', '12'],
      ['D6', '80'],
      ['D7', '7'],
      ['E1', '=SUMIF(A1:A3;"yes";D5:D7)'],
    ]);
    expect(sheetCalculator(cell => cells.get(cell))('E1')).toBe('19');
  });

  it('reports invalid references, cycles and division by zero', () => {
    const cells = new Map([
      ['A1', '=B1'],
      ['B1', '=A1'],
      ['A2', '=1/0'],
      ['A3', '=XFE1048576'],
      ['A4', '=2*'],
    ]);
    const result = sheetCalculator(cell => cells.get(cell));
    expect(result('A1')).toBe('#CYCLE!');
    expect(result('A2')).toBe('#DIV/0!');
    expect(result('A3')).toBe('#RÉF!');
    expect(result('A4')).toBe('#FORMULE!');
  });

  it('supports Excel addresses and evaluates a sparse full-height range', () => {
    expect(address(1_048_575, 16_383)).toBe('XFD1048576');
    expect(address(99, 26)).toBe('AA100');
    expect(coordinates('XFD1048576')).toEqual({
      row: 1_048_575,
      column: 16_383,
    });
    expect(coordinates('XFE1')).toBeUndefined();
    expect(coordinates('A1048577')).toBeUndefined();
    const doc = new Doc();
    const map = sheetMap({ doc: { yDoc: doc } });
    map.set('XFD1', '3');
    map.set('XFD1048576', '5');
    map.set('A1', '=SUM(XFD1:XFD1048576)');
    map.set('B1', '=COUNT(XFD1:XFD1048576)');
    map.set('C1', '=MAX(XFD1:XFD1048576)');
    map.set('canvas:chart:test', 'metadata');
    const calculate = calculateSheet(map);
    expect(calculate('A1')).toBe('8');
    expect(calculate('B1')).toBe('2');
    expect(calculate('C1')).toBe('5');
    doc.destroy();
  });

  it('persists data and the default mode for one document only', () => {
    const editor = { doc: { yDoc: new Doc() } };
    const separate = { doc: { yDoc: new Doc() } };
    const listener = vi.fn();
    const unsubscribe = subscribeToSheet(editor, listener);
    expect(sheetIsOpen(editor)).toBe(false);
    sheetMap(editor).set('A1', '42');
    expect(listener).not.toHaveBeenCalled();
    sheetMap(editor).set(defaultViewKey, 'sheet');
    expect(sheetIsOpen(editor)).toBe(true);
    expect(listener).toHaveBeenCalledTimes(1);

    setSheetOpen(editor, false);
    expect(sheetIsOpen(editor)).toBe(false);
    const reopened = { doc: { yDoc: new Doc() } };
    applyUpdate(reopened.doc.yDoc, encodeStateAsUpdate(editor.doc.yDoc));
    expect(sheetMap(reopened).get('A1')).toBe('42');
    expect(sheetIsOpen(reopened)).toBe(true);
    expect(sheetMap(separate).get('A1')).toBeUndefined();
    expect(sheetIsOpen(separate)).toBe(false);

    unsubscribe();
    setSheetOpen(editor, true);
    expect(listener).toHaveBeenCalledTimes(2);
  });
});

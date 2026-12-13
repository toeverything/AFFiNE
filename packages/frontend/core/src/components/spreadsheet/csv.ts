import { downloadBlob } from '@affine/core/utils/resource';

import { setSheetCell } from './cell-checkbox';
import {
  address,
  calculateSheet,
  coordinates,
  sheetColumns,
  type SheetMap,
  sheetRows,
} from './model';

export const csvImportByteLimit = 10 * 1024 * 1024;

export function exportSpreadsheetCsv(map: SheetMap) {
  const used: { id: string; row: number; column: number }[] = [];
  let lastRow = 0;
  let lastColumn = 0;
  for (const id of map.keys()) {
    const position = coordinates(id);
    if (!position) continue;
    used.push({ id, ...position });
    lastRow = Math.max(lastRow, position.row);
    lastColumn = Math.max(lastColumn, position.column);
  }
  const calculate = calculateSheet(map);
  const quote = (text: string) => '"' + text.replaceAll('"', '""') + '"';
  const sparse = (lastRow + 1) * (lastColumn + 1) > 250_000;
  const lines = sparse
    ? [
        'Cellule;Valeur',
        ...used
          .sort((a, b) => a.row - b.row || a.column - b.column)
          .map(({ id }) => id + ';' + quote(calculate(id))),
      ]
    : Array.from({ length: lastRow + 1 }, (_, row) =>
        Array.from({ length: lastColumn + 1 }, (_, column) =>
          quote(calculate(address(row, column)))
        ).join(';')
      );
  return downloadBlob(
    new Blob(['\ufeff', lines.join('\r\n')], {
      type: 'text/csv;charset=utf-8',
    }),
    sparse ? 'Tableur-cellules.csv' : 'Tableur.csv'
  );
}

function csvDelimiter(text: string) {
  const counts = new Map<string, number>([
    [';', 0],
    [',', 0],
    ['\t', 0],
  ]);
  let quoted = false;
  for (const char of text) {
    if (char === '"') quoted = !quoted;
    else if (!quoted && (char === '\n' || char === '\r')) break;
    else if (!quoted && counts.has(char))
      counts.set(char, (counts.get(char) ?? 0) + 1);
  }
  return [...counts].reduce((best, entry) =>
    entry[1] > best[1] ? entry : best
  )[0];
}

export function importSpreadsheetCsv(
  map: SheetMap,
  source: string,
  sparse = false
) {
  const text = source.replace(/^\ufeff/, '');
  const separator = csvDelimiter(text);
  const cells = new Map<string, string>();
  let row = 0;
  let column = 0;
  let field = '';
  let quoted = false;
  let closed = false;
  let rowAddress = '';

  function save() {
    if (row >= sheetRows + (sparse ? 1 : 0) || column >= sheetColumns)
      throw new Error('Le fichier dépasse les dimensions du tableur.');
    if (sparse) {
      if (row === 0 && field !== (column === 0 ? 'Cellule' : 'Valeur'))
        throw new Error('En-tête CSV invalide.');
      if (column > 1) throw new Error('Adresse ou valeur CSV invalide.');
      if (row > 0) {
        if (column === 0) rowAddress = field;
        else if (coordinates(rowAddress)) cells.set(rowAddress, field);
        else throw new Error('Adresse CSV invalide.');
      }
    } else {
      cells.set(address(row, column), field);
    }
    column++;
    field = '';
    closed = false;
  }

  function endRow() {
    save();
    if (sparse && column !== 2) throw new Error('Ligne CSV incomplète.');
    row++;
    column = 0;
  }

  for (let i = 0; i < text.length; i++) {
    const char = text[i];
    if (quoted) {
      if (char === '"' && text[i + 1] === '"') {
        field += '"';
        i++;
      } else if (char === '"') {
        quoted = false;
        closed = true;
      } else field += char;
    } else if (char === separator) {
      save();
    } else if (char === '\r' || char === '\n') {
      endRow();
      if (char === '\r' && text[i + 1] === '\n') i++;
    } else if (char === '"' && !field && !closed) {
      quoted = true;
    } else if (closed) {
      throw new Error('Guillemets CSV invalides.');
    } else {
      field += char;
    }
  }
  if (quoted) throw new Error('Un champ CSV est resté ouvert.');
  if (field || column || closed) endRow();
  if (!cells.size) return 0;
  const apply = () => {
    for (const [id, value] of cells) setSheetCell(map, id, value);
  };
  if (map.doc) map.doc.transact(apply);
  else apply();
  return cells.size;
}

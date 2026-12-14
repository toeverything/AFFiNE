import { downloadBlob } from '@affine/core/utils/resource';
import { I18n } from '@affine/i18n';

import { setSheetCell } from './cell-checkbox';
import {
  address,
  calculateSheet,
  coordinates,
  needsTextEscape,
  sheetColumns,
  type SheetMap,
  sheetRows,
} from './model';

export const csvImportByteLimit = 10 * 1024 * 1024;

export const csvCellLimit = 250_000;

export function quoteCsvField(text: string) {
  const escaped = needsTextEscape(text) ? "'" + text : text;
  return '"' + escaped.replaceAll('"', '""') + '"';
}
const sparseHeaders = {
  en: ['Cell', 'Value'],
  fr: ['Cellule', 'Valeur'],
};

// Require both the export name and its header. A normal two-column CSV
// beginning with "Cell;Value" should still import at A1.
export function isSparseExport(fileName: string, text: string) {
  const name = fileName.replace(/ \(\d+\)\.csv$/i, '.csv');
  if (!/^(Tableur-cellules|Spreadsheet-cells)\.csv$/i.test(name)) return false;
  const header = text.replace(/^\ufeff/, '').split(/\r?\n/, 1)[0];
  return Object.values(sparseHeaders).some(
    fields => header === fields.join(';')
  );
}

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
  // Two distant cells can span billions of empty positions. Write only their
  // addresses and values once the rectangular export would be too large.
  const sparse = (lastRow + 1) * (lastColumn + 1) > csvCellLimit;
  const french = I18n.language === 'fr';
  const base = french ? 'Tableur' : 'Spreadsheet';
  const cellsFile = french ? 'Tableur-cellules' : 'Spreadsheet-cells';
  const lines = sparse
    ? [
        (french ? sparseHeaders.fr : sparseHeaders.en).join(';'),
        ...used
          .sort((a, b) => a.row - b.row || a.column - b.column)
          .map(({ id }) => id + ';' + quoteCsvField(calculate(id))),
      ]
    : Array.from({ length: lastRow + 1 }, (_, row) =>
        Array.from({ length: lastColumn + 1 }, (_, column) =>
          quoteCsvField(calculate(address(row, column)))
        ).join(';')
      );
  return downloadBlob(
    new Blob(['\ufeff', lines.join('\r\n')], {
      type: 'text/csv;charset=utf-8',
    }),
    `${sparse ? cellsFile : base}.csv`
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

function parseCsv(source: string, sparse: boolean) {
  const text = source.replace(/^\ufeff/, '');
  const separator = csvDelimiter(text);
  const cells = new Map<string, string>();
  let row = 0;
  let column = 0;
  let field = '';
  let quoted = false;
  let closed = false;
  let rowAddress = '';
  let count = 0;

  // Count input cells, including blanks and repeated sparse addresses, before
  // allocating entries. Empty fields must still clear existing values.
  function addCell(id: string) {
    if (++count > csvCellLimit)
      throw new Error(
        I18n['com.affine.spreadsheet.csv.cell-limit']({
          limit: String(csvCellLimit),
        })
      );
    cells.set(id, field);
  }

  function readSparseField() {
    if (column > 1)
      throw new Error(I18n['com.affine.spreadsheet.csv.invalid-row']());
    if (row === 0) {
      // Exports created in either language must open in both interfaces.
      const valid = Object.values(sparseHeaders).some(
        fields => field === fields[column]
      );
      if (!valid) throw new Error(I18n['com.affine.spreadsheet.csv.header']());
      return;
    }
    if (column === 0) {
      rowAddress = field;
      return;
    }
    if (!coordinates(rowAddress)) {
      throw new Error(I18n['com.affine.spreadsheet.csv.invalid-address']());
    }
    addCell(rowAddress);
  }

  function finishField() {
    if (row >= sheetRows + (sparse ? 1 : 0) || column >= sheetColumns)
      throw new Error(I18n['com.affine.spreadsheet.csv.bounds']());
    if (sparse) readSparseField();
    else addCell(address(row, column));
    column++;
    field = '';
    closed = false;
  }

  function endRow() {
    finishField();
    if (sparse && column !== 2)
      throw new Error(I18n['com.affine.spreadsheet.csv.incomplete']());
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
      finishField();
    } else if (char === '\r' || char === '\n') {
      endRow();
      if (char === '\r' && text[i + 1] === '\n') i++;
    } else if (char === '"' && !field && !closed) {
      quoted = true;
    } else if (closed) {
      throw new Error(I18n['com.affine.spreadsheet.csv.invalid-quotes']());
    } else {
      field += char;
    }
  }
  if (quoted) throw new Error(I18n['com.affine.spreadsheet.csv.unclosed']());
  if (field || column || closed) endRow();
  return cells;
}

export function importSpreadsheetCsv(
  map: SheetMap,
  source: string,
  sparse = false
) {
  // Parse the entire file before writing. A malformed final row must not
  // leave a partial import in the document or in other open views.
  const cells = parseCsv(source, sparse);
  if (!cells.size) return 0;
  const apply = () => {
    for (const [id, value] of cells) setSheetCell(map, id, value);
  };
  if (map.doc) map.doc.transact(apply);
  else apply();
  return cells.size;
}

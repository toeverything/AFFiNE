import { toast } from '@affine/component';
import { useCallback } from 'react';

import {
  csvImportByteLimit,
  exportSpreadsheetCsv,
  importSpreadsheetCsv,
} from './csv';
import { sheetMap } from './model';

export function useSpreadsheetCsv(
  editor: Parameters<typeof sheetMap>[0],
  canImport: boolean
) {
  const map = sheetMap(editor);
  const exportCsv = useCallback(() => {
    exportSpreadsheetCsv(map).catch(() => toast('Export CSV impossible.'));
  }, [map]);
  const importCsv = useCallback(() => {
    if (!canImport) return;
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = '.csv,text/csv';
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file) return;
      if (file.size > csvImportByteLimit) {
        toast('Le fichier CSV dépasse 10 Mo.');
        return;
      }
      file
        .text()
        .then(text => {
          const sparse =
            /^Tableur-cellules(?: \(\d+\))?\.csv$/i.test(file.name) &&
            /^\ufeff?Cellule;Valeur(?:\r?\n|$)/.test(text);
          const count = importSpreadsheetCsv(map, text, sparse);
          toast(
            count ? 'CSV importé dans le tableur.' : 'Le fichier CSV est vide.'
          );
        })
        .catch((error: unknown) =>
          toast(
            error instanceof Error ? error.message : 'Import CSV impossible.'
          )
        );
    };
    input.click();
  }, [canImport, map]);
  return { importCsv, exportCsv };
}

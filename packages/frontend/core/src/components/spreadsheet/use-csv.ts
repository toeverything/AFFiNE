import { toast } from '@affine/component';
import { I18n } from '@affine/i18n';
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
    exportSpreadsheetCsv(map).catch(() =>
      toast(I18n['com.affine.spreadsheet.csv.export-error']())
    );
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
        toast(I18n['com.affine.spreadsheet.csv.file-too-large']());
        return;
      }
      file
        .text()
        .then(text => {
          const sparse =
            /^(?:Tableur-cellules|Spreadsheet-cells)(?: \(\d+\))?\.csv$/i.test(
              file.name
            ) && /^\ufeff?(?:Cellule;Valeur|Cell;Value)(?:\r?\n|$)/.test(text);
          const count = importSpreadsheetCsv(map, text, sparse);
          toast(
            count
              ? I18n['com.affine.spreadsheet.csv.success']()
              : I18n['com.affine.spreadsheet.csv.empty']()
          );
        })
        .catch((error: unknown) =>
          toast(
            error instanceof Error
              ? error.message
              : I18n['com.affine.spreadsheet.csv.failure']()
          )
        );
    };
    input.click();
  }, [canImport, map]);
  return { importCsv, exportCsv };
}

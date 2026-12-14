import { toast } from '@affine/component';
import { I18n } from '@affine/i18n';
import { useCallback, useLayoutEffect, useRef } from 'react';

import {
  csvImportByteLimit,
  exportSpreadsheetCsv,
  importSpreadsheetCsv,
  isSparseExport,
} from './csv';
import { sheetMap } from './model';

export function useSpreadsheetCsv(
  editor: Parameters<typeof sheetMap>[0],
  canImport: boolean
) {
  const map = sheetMap(editor);
  const pending = useRef<AbortController | null>(null);
  useLayoutEffect(() => {
    return () => pending.current?.abort();
  }, [canImport, map]);
  const exportCsv = useCallback(() => {
    exportSpreadsheetCsv(map).catch(() =>
      toast(I18n['com.affine.spreadsheet.csv.export-error']())
    );
  }, [map]);
  const importCsv = useCallback(() => {
    if (!canImport) return;
    pending.current?.abort();
    const request = new AbortController();
    pending.current = request;
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = '.csv,text/csv';
    input.onchange = () => {
      const file = input.files?.[0];
      if (!file || request.signal.aborted) return;
      if (file.size > csvImportByteLimit) {
        toast(I18n['com.affine.spreadsheet.csv.file-too-large']());
        return;
      }
      file
        .text()
        .then(text => {
          // Permission or document may have changed during the asynchronous read.
          if (request.signal.aborted) return;
          const sparse = isSparseExport(file.name, text);
          const count = importSpreadsheetCsv(map, text, sparse);
          toast(
            count
              ? I18n['com.affine.spreadsheet.csv.success']()
              : I18n['com.affine.spreadsheet.csv.empty']()
          );
        })
        .catch((error: unknown) => {
          if (request.signal.aborted) return;
          toast(
            error instanceof Error
              ? error.message
              : I18n['com.affine.spreadsheet.csv.failure']()
          );
        });
    };
    input.click();
  }, [canImport, map]);
  return { importCsv, exportCsv };
}

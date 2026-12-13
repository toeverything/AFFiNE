import './grid.css';

import { useTranslation } from '@affine/i18n';
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react';

import type { ChartPlacementActions } from './chart-panel';
import { mountSpreadsheet, type SpreadsheetViewport } from './grid';
import { mountSpreadsheetIntegrations } from './integration';
import { sheetIsOpen, type SheetMap, subscribeToSheet } from './model';

export function useSpreadsheetMode(editor: Parameters<typeof sheetIsOpen>[0]) {
  const subscribe = useCallback(
    (listener: () => void) => subscribeToSheet(editor, listener),
    [editor]
  );
  const snapshot = useCallback(() => sheetIsOpen(editor), [editor]);
  return useSyncExternalStore(subscribe, snapshot, () => false);
}

const savedViewports = new WeakMap<SheetMap, SpreadsheetViewport>();

export function SpreadsheetPanel({
  map,
  readonly,
  initialCell,
  rememberViewport,
  placement,
}: {
  map: SheetMap;
  readonly: boolean;
  initialCell?: string;
  rememberViewport?: boolean;
  placement: ChartPlacementActions;
}) {
  const {
    i18n: { language },
  } = useTranslation();
  const container = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!container.current) return;
    return mountSpreadsheet(container.current, map, readonly, {
      initialCell,
      ...(rememberViewport
        ? {
            savedViewport: savedViewports.get(map),
            onViewportChange: (state: SpreadsheetViewport) => {
              savedViewports.set(map, state);
            },
          }
        : {}),
      ...placement,
    });
  }, [map, readonly, initialCell, rememberViewport, placement, language]);

  return <div ref={container} className="spreadsheet-panel" />;
}

export function SpreadsheetIntegrations({
  editor,
  mode,
  readonly,
  placement,
}: {
  editor: Parameters<typeof mountSpreadsheetIntegrations>[1];
  mode: string;
  readonly: boolean;
  placement: ChartPlacementActions;
}) {
  const {
    i18n: { language },
  } = useTranslation();
  const anchor = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!anchor.current) return;
    return mountSpreadsheetIntegrations(
      anchor.current,
      editor,
      mode,
      readonly,
      placement
    );
  }, [editor, mode, readonly, placement, language]);

  return <div hidden ref={anchor} />;
}

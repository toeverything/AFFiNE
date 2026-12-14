import './page-detail-editor.css';

import { I18n } from '@affine/i18n';
import { type NoteBlockModel, NoteDisplayMode } from '@blocksuite/affine/model';
import { useLiveData, useService } from '@toeverything/infra';
import clsx from 'clsx';
import { useCallback, useEffect, useMemo } from 'react';

import type { AffineEditorContainer } from '../blocksuite/block-suite-editor';
import { BlockSuiteEditor } from '../blocksuite/block-suite-editor';
import {
  chartBlockFlavour,
  type ChartBlockModel,
} from '../blocksuite/chart/model';
import { placeEditorChart } from '../blocksuite/chart/placement';
import { DocService } from '../modules/doc';
import { EditorService } from '../modules/editor';
import { EditorSettingService } from '../modules/editor-setting';
import * as styles from './page-detail-editor.css';
import { chartHeight, chartWidth } from './spreadsheet/chart-image';
import type {
  ChartPlacementActions,
  InsertChartImage,
} from './spreadsheet/chart-panel';
import { setSheetOpen, sheetLocation, sheetMap } from './spreadsheet/model';
import {
  SpreadsheetIntegrations,
  SpreadsheetPanel,
  useSpreadsheetMode,
} from './spreadsheet/spreadsheet';

declare global {
  // oxlint-disable-next-line no-var
  var currentEditor: AffineEditorContainer | undefined;
}

export type OnLoadEditor = (
  editor: AffineEditorContainer
) => (() => void) | void;

export interface PageDetailEditorProps {
  onLoad?: OnLoadEditor;
  readonly?: boolean;
  spreadsheetReadonly?: boolean;
  rememberSpreadsheetViewport?: boolean;
}

type DocMetaWithHeaderImage = {
  headerImage?: string;
};

export const PageDetailEditor = ({
  onLoad,
  readonly,
  spreadsheetReadonly = readonly,
  rememberSpreadsheetViewport,
}: PageDetailEditorProps) => {
  const editor = useService(EditorService).editor;
  const mode = useLiveData(editor.mode$);
  const defaultOpenProperty = useLiveData(editor.defaultOpenProperty$);

  const doc = useService(DocService).doc;
  const docMeta = useLiveData(doc.meta$) as DocMetaWithHeaderImage | null;
  const pageWidth = useLiveData(doc.properties$.selector(p => p.pageWidth));

  const isSharedMode = editor.isSharedMode;
  const spreadsheetOpen = useSpreadsheetMode(editor);
  const trash = useLiveData(doc.trash$);
  const spreadsheetEnabled = !isSharedMode && !trash;
  const showSpreadsheet = spreadsheetEnabled && spreadsheetOpen;
  const editorSetting = useService(EditorSettingService).editorSetting;
  const settings = useLiveData(
    editorSetting.settings$.selector(s => ({
      fontFamily: s.fontFamily,
      customFontFamily: s.customFontFamily,
      fullWidthLayout: s.fullWidthLayout,
    }))
  );
  const fullWidthLayout = pageWidth
    ? pageWidth === 'fullWidth'
    : settings.fullWidthLayout;

  const insertChartImage = useCallback<InsertChartImage>(
    async (image, caption) => {
      const store = doc.blockSuiteDoc;
      if (spreadsheetReadonly || store.readonly)
        throw new Error(I18n['com.affine.spreadsheet.readonly']());

      const root = store.root;
      if (!root) throw new Error(I18n['com.affine.spreadsheet.unavailable']());
      const sourceId = await store.blobSync.set(image);
      if (store.root !== root || store.readonly || doc.trash$.value)
        throw new Error(I18n['com.affine.spreadsheet.unavailable']());

      const props = {
        sourceId,
        caption,
        size: image.size,
        width: chartWidth,
        height: chartHeight,
      };
      const note = root.children.find(
        (child): child is NoteBlockModel =>
          child.flavour === 'affine:note' &&
          (child as NoteBlockModel).props.displayMode !==
            NoteDisplayMode.EdgelessOnly
      );
      const parent =
        note?.id ??
        store.addBlock(
          'affine:note',
          { displayMode: NoteDisplayMode.DocOnly },
          root.id
        );
      const block = store.addBlock('affine:image', props, parent);
      editor.setMode('page');
      setSheetOpen(editor, false);
      editor.setSelector({ blockIds: [block] });
    },
    [doc, editor, spreadsheetReadonly]
  );

  const placement = useMemo<ChartPlacementActions>(
    () => ({
      // In mobile Edgeless the sheet can be editable while the document
      // store is read-only. Only offer destinations that accept writes.
      ...(!readonly &&
        !spreadsheetReadonly && {
          placeChart: (key: string) =>
            placeEditorChart(editor, 'edgeless', key),
          placeInNote: (key: string) => placeEditorChart(editor, 'page', key),
          insertChartImage,
        }),
      chartInDocument: key =>
        (
          doc.blockSuiteDoc.getModelsByFlavour(
            chartBlockFlavour
          ) as ChartBlockModel[]
        ).some(model => model.props.sheetChart === key),
    }),
    [doc, editor, readonly, spreadsheetReadonly, insertChartImage]
  );

  useEffect(() => {
    editor.doc.blockSuiteDoc.readonly = readonly ?? false;
  }, [editor, readonly]);

  return (
    <>
      {showSpreadsheet && (
        <SpreadsheetPanel
          map={sheetMap(editor)}
          readonly={spreadsheetReadonly ?? false}
          initialCell={sheetLocation(editor)}
          viewportOwner={rememberSpreadsheetViewport ? editor : undefined}
          placement={placement}
        />
      )}
      {!showSpreadsheet && docMeta?.headerImage && (
        <img
          src={docMeta.headerImage}
          alt="Document header"
          style={{
            width: '100%',
            maxHeight: 240,
            objectFit: 'cover',
            borderRadius: 8,
            marginBottom: 12,
          }}
        />
      )}

      {spreadsheetEnabled && !showSpreadsheet && (
        <SpreadsheetIntegrations
          editor={editor}
          mode={mode}
          placement={placement}
          readonly={
            (mode === 'edgeless' ? spreadsheetReadonly : readonly) ?? false
          }
        />
      )}
      <BlockSuiteEditor
        className={clsx(styles.editor, {
          'full-screen': !isSharedMode && fullWidthLayout,
          'is-public': isSharedMode,
          'affine-prototype-hide-editor': showSpreadsheet,
        })}
        mode={mode}
        defaultOpenProperty={defaultOpenProperty}
        page={editor.doc.blockSuiteDoc}
        shared={isSharedMode}
        readonly={readonly}
        onEditorReady={onLoad}
      />
    </>
  );
};

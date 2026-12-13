import { RadioGroup, type RadioItem } from '@affine/component';
import { registerAffineCommand } from '@affine/core/commands';
import { spreadsheetDragAttributes } from '@affine/core/components/spreadsheet/integration';
import { setSheetOpen } from '@affine/core/components/spreadsheet/model';
import { useSpreadsheetMode } from '@affine/core/components/spreadsheet/spreadsheet';
import { EditorService } from '@affine/core/modules/editor';
import { ViewService, WorkbenchService } from '@affine/core/modules/workbench';
import { useI18n } from '@affine/i18n';
import { track } from '@affine/track';
import type { DocMode } from '@blocksuite/affine/model';
import {
  DatabaseTableViewIcon,
  EdgelessIcon,
  PageIcon,
} from '@blocksuite/icons/rc';
import {
  useLiveData,
  useService,
  useServiceOptional,
} from '@toeverything/infra';
import { useCallback, useEffect, useMemo } from 'react';

import { switchItem } from './style.css';
import { EdgelessSwitchItem, PageSwitchItem } from './switch-items';

export interface EditorModeSwitchProps {
  pageId: string;
  isPublic?: boolean;
  publicMode?: DocMode;
}

const EdgelessRadioItem: RadioItem = {
  value: 'edgeless',
  label: <EdgelessSwitchItem />,
  testId: 'switch-edgeless-mode-button',
  className: switchItem,
};
const PageRadioItem: RadioItem = {
  value: 'page',
  label: <PageSwitchItem />,
  testId: 'switch-page-mode-button',
  className: switchItem,
};

const SpreadsheetRadioItem: RadioItem = {
  value: 'spreadsheet',
  label: <DatabaseTableViewIcon width={18} height={18} />,
  testId: 'switch-spreadsheet-mode-button',
  className: switchItem,
};

type EditorView = DocMode | 'spreadsheet';

export const EditorModeSwitch = () => {
  const t = useI18n();
  const editor = useService(EditorService).editor;
  const trash = useLiveData(editor.doc.trash$);
  const spreadsheetOpen = useSpreadsheetMode(editor);
  const showSpreadsheet = !editor.isSharedMode && !trash;
  const currentMode = useLiveData(editor.mode$);
  const view = useServiceOptional(ViewService)?.view;
  const workbench = useServiceOptional(WorkbenchService)?.workbench;
  const activeView = useLiveData(workbench?.activeView$);
  const isActiveView = activeView?.id && activeView?.id === view?.id;

  const togglePage = useCallback(() => {
    if (currentMode === 'page' || trash) return;
    editor.setMode('page');
    editor.setSelector(undefined);
    track.$.header.actions.switchPageMode({ mode: 'page' });
  }, [currentMode, editor, trash]);

  const toggleEdgeless = useCallback(() => {
    if (currentMode === 'edgeless' || trash) return;
    editor.setMode('edgeless');
    editor.setSelector(undefined);
    track.$.header.actions.switchPageMode({ mode: 'edgeless' });
  }, [currentMode, editor, trash]);

  const onModeChange = useCallback(
    (mode: EditorView) => {
      if (showSpreadsheet) setSheetOpen(editor, mode === 'spreadsheet');
      if (mode === 'page') togglePage();
      if (mode === 'edgeless') toggleEdgeless();
    },
    [editor, showSpreadsheet, toggleEdgeless, togglePage]
  );

  const shouldHide = useCallback(
    (mode: DocMode) => trash && currentMode !== mode,
    [currentMode, trash]
  );

  useEffect(() => {
    if (trash || currentMode === undefined || !isActiveView) return;
    return registerAffineCommand({
      id: 'affine:doc-mode-switch',
      category: 'editor:page',
      label:
        currentMode === 'page'
          ? t['com.affine.cmdk.switch-to-edgeless']()
          : t['com.affine.cmdk.switch-to-page'](),
      icon: currentMode === 'page' ? <EdgelessIcon /> : <PageIcon />,
      keyBinding: {
        binding: 'Alt+KeyS',
        capture: true,
      },
      run: () => onModeChange(currentMode === 'edgeless' ? 'page' : 'edgeless'),
    });
  }, [currentMode, isActiveView, onModeChange, t, trash]);

  return (
    <PureEditorModeSwitch
      mode={showSpreadsheet && spreadsheetOpen ? 'spreadsheet' : currentMode}
      showSpreadsheet={showSpreadsheet}
      setMode={onModeChange}
      openSpreadsheet={() => onModeChange('spreadsheet')}
      spreadsheetDragEditor={
        showSpreadsheet && !spreadsheetOpen && currentMode === 'edgeless'
          ? editor
          : undefined
      }
      hidePage={shouldHide('page')}
      hideEdgeless={shouldHide('edgeless')}
    />
  );
};

export interface PureEditorModeSwitchProps {
  mode?: EditorView;
  setMode?: (mode: DocMode) => void;
  showSpreadsheet?: boolean;
  openSpreadsheet?: () => void;
  spreadsheetDragEditor?: Parameters<typeof spreadsheetDragAttributes>[0];
  hidePage?: boolean;
  hideEdgeless?: boolean;
}

export const PureEditorModeSwitch = ({
  mode,
  setMode,
  hidePage,
  hideEdgeless,
  showSpreadsheet,
  openSpreadsheet,
  spreadsheetDragEditor,
}: PureEditorModeSwitchProps) => {
  const t = useI18n();
  const sheetLabel = t['com.affine.spreadsheet.name']();
  const items = useMemo(() => {
    const sheetItem = {
      ...SpreadsheetRadioItem,
      attrs: {
        'aria-label': sheetLabel,
        title: sheetLabel,
        ...(spreadsheetDragEditor &&
          spreadsheetDragAttributes(spreadsheetDragEditor)),
      },
    };
    return [
      ...(hidePage ? [] : [PageRadioItem]),
      ...(hideEdgeless ? [] : [EdgelessRadioItem]),
      ...(showSpreadsheet ? [sheetItem] : []),
    ];
  }, [
    hideEdgeless,
    hidePage,
    sheetLabel,
    showSpreadsheet,
    spreadsheetDragEditor,
  ]);
  return (
    <RadioGroup
      iconMode
      itemHeight={24}
      borderRadius={8}
      padding={4}
      gap={8}
      value={mode}
      items={items}
      onChange={(mode: EditorView) => {
        if (mode === 'spreadsheet') openSpreadsheet?.();
        else setMode?.(mode);
      }}
    />
  );
};

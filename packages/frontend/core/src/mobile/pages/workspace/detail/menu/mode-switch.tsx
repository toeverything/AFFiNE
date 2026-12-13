import {
  RadioGroup,
  type RadioItem,
  useMobileMenuController,
} from '@affine/component';
import { setSheetOpen } from '@affine/core/components/spreadsheet/model';
import { useSpreadsheetMode } from '@affine/core/components/spreadsheet/spreadsheet';
import { EditorService } from '@affine/core/modules/editor';
import { useI18n } from '@affine/i18n';
import track from '@affine/track';
import type { DocMode } from '@blocksuite/affine/model';
import { useLiveData, useService } from '@toeverything/infra';
import { useCallback } from 'react';

import * as styles from './mode-switch.css';

const EdgelessRadioItem: RadioItem = {
  value: 'edgeless',
  label: 'Edgeless',
  testId: 'switch-edgeless-mode-button',
};
const PageRadioItem: RadioItem = {
  value: 'page',
  label: 'Page',
  testId: 'switch-page-mode-button',
};
export const EditorModeSwitch = () => {
  const t = useI18n();
  const items = [
    PageRadioItem,
    EdgelessRadioItem,
    {
      value: 'spreadsheet',
      label: t['com.affine.spreadsheet.name'](),
      testId: 'switch-spreadsheet-mode-button',
    },
  ] satisfies RadioItem[];

  const { close } = useMobileMenuController();
  const editor = useService(EditorService).editor;
  const trash = useLiveData(editor.doc.trash$);
  const isSharedMode = editor.isSharedMode;
  const currentMode = useLiveData(editor.mode$);
  const spreadsheetOpen = useSpreadsheetMode(editor);

  const onToggle = useCallback(
    (mode: DocMode | 'spreadsheet') => {
      setSheetOpen(editor, mode === 'spreadsheet');
      if (mode !== 'spreadsheet') {
        editor.setMode(mode);
        editor.setSelector(undefined);
        track.$.header.actions.switchPageMode({ mode });
      }
      close();
    },
    [close, editor]
  );

  if (trash || isSharedMode) {
    return null;
  }

  return (
    <div className={styles.radioWrapper}>
      <RadioGroup
        itemHeight={28}
        width="100%"
        borderRadius={8}
        padding={2}
        gap={4}
        value={spreadsheetOpen ? 'spreadsheet' : currentMode}
        items={items}
        onChange={onToggle}
      />
    </div>
  );
};

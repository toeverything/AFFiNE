import {
  useLiveData,
  useService,
  useServiceOptional,
} from '@toeverything/infra';
import { useCallback, useEffect } from 'react';

import { useGuard } from '../../components/guard';
import { setSheetOpen } from '../../components/spreadsheet/model';
import { DocsService } from '../../modules/doc';
import { EditorService } from '../../modules/editor';
import type { FolderNode } from '../../modules/organize';
import { WorkbenchService } from '../../modules/workbench';
import { WorkspaceLocalState, WorkspaceService } from '../../modules/workspace';
import { chartExampleOptions, chartExampleTitle } from './example';

const exampleIdKey = 'chart-example-doc';

export function useOpenChartExample() {
  const docs = useService(DocsService);
  const state = useService(WorkspaceLocalState);
  const workbench = useService(WorkbenchService).workbench;
  const editor = useServiceOptional(EditorService)?.editor;
  const canCreate = useGuard('Workspace_CreateDoc');
  const ready = useLiveData(docs.list.isReady$);
  const open = useCallback(() => {
    const savedId = state.get<string>(exampleIdKey);
    let record = savedId ? docs.list.doc$(savedId).value : undefined;
    if (!record || record.trash$.value) {
      record = docs.createDoc(chartExampleOptions());
      state.set(exampleIdKey, record.id);
    }
    if (editor?.doc.id === record.id) {
      setSheetOpen(editor, false);
      editor.setMode('page');
    }
    workbench.openDoc({ docId: record.id, mode: 'page' });
  }, [docs, editor, state, workbench]);
  return ready && canCreate ? open : undefined;
}

// Also upgrade local demo workspaces created before the example lived in First Folder.
// Removing or moving the link afterwards is a user choice, so only do this once.
export function useFirstFolderChartExample(
  folders: FolderNode[],
  loading: boolean
) {
  const docs = useService(DocsService);
  const local = useService(WorkspaceService).workspace.flavour === 'local';
  const state = useService(WorkspaceLocalState);
  const canCreate = useGuard('Workspace_CreateDoc');
  const ready = useLiveData(docs.list.isReady$);
  useEffect(() => {
    const installed = 'chart-example-in-first-folder';
    if (!local || !ready || !canCreate || loading || state.get(installed))
      return;
    const folder = folders.find(item => item.name$.value === 'First Folder');
    if (!folder) return;
    const savedId = state.get<string>(exampleIdKey);
    const records = docs.list.docs$.value;
    if (
      !savedId &&
      !records.some(item =>
        item.title$.value.startsWith('How to use folder and Tags')
      )
    )
      return;
    // Early versions created the tutorial in French regardless of the workspace language.
    const title = chartExampleTitle();
    const existing = savedId
      ? docs.list.doc$(savedId).value
      : records.find(
          item =>
            item.title$.value === title ||
            item.title$.value === 'Découvrir les graphiques'
        );
    if ((savedId && !existing) || existing?.trash$.value) {
      state.set(installed, true);
      return;
    }
    const record = existing ?? docs.createDoc(chartExampleOptions());
    state.set(exampleIdKey, record.id);
    if (
      !folder.children$.value.some(
        child => child.type$.value === 'doc' && child.data$.value === record.id
      )
    ) {
      folder.createLink('doc', record.id, folder.indexAt('after'));
    }
    state.set(installed, true);
  }, [canCreate, docs, folders, loading, local, ready, state]);
}

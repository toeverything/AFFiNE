import {
  useLiveData,
  useService,
  useServiceOptional,
} from '@toeverything/infra';
import { useCallback, useEffect } from 'react';

import { useGuard } from '../../components/guard';
import { setSheetOpen, sheetMap } from '../../components/spreadsheet/model';
import { DocsService } from '../../modules/doc';
import { EditorService } from '../../modules/editor';
import type { FolderNode } from '../../modules/organize';
import { WorkbenchService } from '../../modules/workbench';
import { WorkspaceLocalState, WorkspaceService } from '../../modules/workspace';
import {
  chartExampleMarker,
  chartExampleOptions,
  chartExampleTitle,
} from './example';
import { chartBlockFlavour, type ChartBlockModel } from './model';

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

// A title is only a hint. Legacy examples predate the marker but contain
// both a spreadsheet chart and a chart backed by a native table.
async function isChartExample(docs: DocsService, id: string) {
  const { doc, release } = docs.open(id);
  try {
    await doc.waitForSyncReady();
    const sheet = sheetMap({ doc });
    if (sheet.get(chartExampleMarker) === '1') return true;
    const charts = doc.blockSuiteDoc.getModelsByFlavour(
      chartBlockFlavour
    ) as ChartBlockModel[];
    return (
      charts.some(
        chart => chart.props.sheetChart && sheet.has(chart.props.sheetChart)
      ) && charts.some(chart => chart.props.tableChart)
    );
  } finally {
    release();
  }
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
    let cancelled = false;
    const install = (id?: string) => {
      if (
        cancelled ||
        state.get(installed) ||
        state.get(exampleIdKey) !== savedId
      )
        return;
      const record = id
        ? docs.list.doc$(id).value
        : docs.createDoc(chartExampleOptions());
      if (!record || record.trash$.value) return;
      state.set(exampleIdKey, record.id);
      if (
        !folder.children$.value.some(
          child =>
            child.type$.value === 'doc' && child.data$.value === record.id
        )
      ) {
        folder.createLink('doc', record.id, folder.indexAt('after'));
      }
      state.set(installed, true);
    };
    if (existing && !savedId) {
      isChartExample(docs, existing.id)
        .then(matches => install(matches ? existing.id : undefined))
        .catch(() => {
          // Retry on a later mount instead of overwriting an unreadable document.
        });
    } else install(savedId);
    return () => {
      cancelled = true;
    };
  }, [canCreate, docs, folders, loading, local, ready, state]);
}

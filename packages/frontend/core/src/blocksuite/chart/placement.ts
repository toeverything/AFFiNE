import type { Editor } from '@affine/core/modules/editor';
import { I18n } from '@affine/i18n';
import { EdgelessCRUDIdentifier } from '@blocksuite/affine/blocks/surface';
import { Bound } from '@blocksuite/affine/global/gfx';
import {
  type DocMode,
  type NoteBlockModel,
  NoteDisplayMode,
} from '@blocksuite/affine/model';
import type { BlockStdScope } from '@blocksuite/affine/std';
import { GfxControllerIdentifier } from '@blocksuite/affine/std/gfx';
import type { Store } from '@blocksuite/affine/store';

import type { ChartType } from '../../components/spreadsheet/chart-model';
import { newOwnChart } from '../../components/spreadsheet/chart-own-data';
import {
  setSheetOpen,
  sheetIsOpen,
  sheetMap,
} from '../../components/spreadsheet/model';
import {
  chartBlockFlavour,
  type ChartBlockModel,
  type ChartBlockProps,
} from './model';
import { defaultTableChart } from './table-source';

export function defaultChartProps(type: ChartType = 'bar'): ChartBlockProps {
  return {
    tableChart: null,
    sheetChart: '',
    sourceMode: 'own',
    ownChart: newOwnChart(type),
  };
}

function findPlacedChart(store: Store, canvas: boolean, sheetChart: string) {
  return (
    store.getModelsByFlavour(chartBlockFlavour) as ChartBlockModel[]
  ).find(block => {
    if (
      block.props.sheetChart !== sheetChart ||
      block.props.sourceMode === 'own' ||
      block.props.sourceMode === 'table'
    )
      return false;
    const note = store.getParent(block);
    if (note?.flavour === 'affine:surface') return canvas;
    return (
      note?.flavour === 'affine:note' &&
      ((note as NoteBlockModel).props.displayMode ===
        NoteDisplayMode.EdgelessOnly) ===
        canvas
    );
  });
}

export function insertCanvasChart(
  store: Store,
  props: ChartBlockProps,
  std: BlockStdScope
) {
  const { viewport, surface } = std.get(GfxControllerIdentifier);
  if (!surface || store.readonly)
    throw new Error(I18n['com.affine.spreadsheet.chart.unavailable-insert']());
  const bounds = new Bound(
    viewport.centerX - 240,
    viewport.centerY - 160,
    480,
    320
  );
  const notes = store.getModelsByFlavour('affine:note') as NoteBlockModel[];
  const occupied = notes
    .filter(note => note.props.displayMode !== NoteDisplayMode.DocOnly)
    .map(note => note.elementBound)
    .concat(
      surface.children
        .filter(block => block.flavour === chartBlockFlavour)
        .map(block => (block as ChartBlockModel).elementBound)
    )
    .sort((a, b) => a.x - b.x);
  for (const other of occupied) {
    if (bounds.isOverlapWithBound(other)) bounds.x = other.maxX + 24;
  }
  return std
    .get(EdgelessCRUDIdentifier)
    .addBlock(
      chartBlockFlavour,
      { ...props, xywh: bounds.serialize() },
      surface.id
    );
}

export function revealCanvasChart(std: BlockStdScope, id: string) {
  const element = std.store.getModelById(id) as
    | NoteBlockModel
    | ChartBlockModel
    | null;
  if (!element) return;
  const { viewport, selection } = std.get(GfxControllerIdentifier);
  const bounds = element.elementBound;
  const zoom = Math.min(
    1,
    (viewport.width - 40) / bounds.w,
    (viewport.height - 80) / bounds.h
  );
  if (zoom > 0) viewport.setViewport(zoom, bounds.center, true);
  selection.set({ elements: [id], editing: element.flavour === 'affine:note' });
}

export async function placeEditorChart(
  editor: Editor,
  mode: DocMode,
  key?: string
) {
  const store = editor.doc.blockSuiteDoc;
  const editable = () =>
    store.root &&
    !store.readonly &&
    !editor.isSharedMode &&
    !editor.readOnlyMode$.value &&
    !editor.doc.trash$.value &&
    (!key || sheetMap(editor).has(key));
  if (!editable())
    throw new Error(I18n['com.affine.spreadsheet.chart.unavailable-insert']());

  const canvas = mode === 'edgeless';
  let std: BlockStdScope | undefined;
  if (canvas) {
    editor.setSelector(undefined);
    editor.setMode('edgeless');
    setSheetOpen(editor, false);
    const container = await editor.editorContainer$.waitFor(
      view => view?.mode === 'edgeless',
      AbortSignal.timeout(15000)
    );
    await container?.updateComplete;
    if (
      !editable() ||
      editor.mode$.value !== mode ||
      !container?.host ||
      container !== editor.editorContainer$.value
    )
      throw new Error(I18n['com.affine.spreadsheet.canvas.unavailable']());
    std = container.host.std;
  }

  const root = store.root;
  if (!root)
    throw new Error(I18n['com.affine.spreadsheet.chart.unavailable-insert']());
  const existing = key ? findPlacedChart(store, canvas, key) : undefined;
  // Previously a chart on the canvas was the child of an edgeless-only note.
  const parent = existing && store.getParent(existing);
  let id =
    canvas && parent?.flavour === 'affine:note' ? parent.id : existing?.id;
  if (!id) {
    store.captureSync();
    store.transact(() => {
      // The document menu has always offered the native table when present.
      const table = !key && defaultTableChart(store);
      const props = key
        ? { sheetChart: key, tableChart: null }
        : table
          ? { sheetChart: '', tableChart: table }
          : defaultChartProps();
      if (std) {
        id = insertCanvasChart(store, props, std);
      } else {
        const note = root.children.findLast(
          child =>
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
        id = store.addBlock(chartBlockFlavour, props, parent);
      }
    });
  }
  if (!id)
    throw new Error(I18n['com.affine.spreadsheet.chart.unavailable-insert']());
  if (std) {
    revealCanvasChart(std, id);
  } else {
    // Finish the local write before showing a note that can be reloaded immediately.
    const initialMode = editor.mode$.value;
    const wasInSheet = sheetIsOpen(editor);
    const previousSelection = editor.selector$.value;
    const previousFocus = document.activeElement;
    await editor.doc.workspace.engine.doc.waitForUpdated(editor.doc.id);
    // Saving must not navigate away from a view selected in the meantime.
    if (
      !editable() ||
      editor.mode$.value !== initialMode ||
      sheetIsOpen(editor) !== wasInSheet ||
      editor.selector$.value !== previousSelection ||
      (document.activeElement !== previousFocus &&
        document.activeElement?.closest('affine-chart-block, dialog[open]')) ||
      !store.getModelById(id)
    )
      return;
    editor.setMode('page');
    setSheetOpen(editor, false);
    editor.setSelector({ blockIds: [id] });
  }
}

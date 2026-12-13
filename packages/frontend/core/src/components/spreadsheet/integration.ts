import { I18n } from '@affine/i18n';

import { mountCanvasCharts } from './canvas-charts';
import {
  type CanvasViewport,
  type Placement,
  type Position,
  positionCanvasCard,
} from './canvas-layout';
import type { ChartPlacementActions } from './chart-panel';
import { mountSpreadsheet } from './grid';
import {
  calculateSheet,
  coordinates,
  setSheetOpen,
  type SheetMap,
  sheetMap,
} from './model';

const canvasPlacementKey = 'canvasPlacement';
const spreadsheetDragType = 'application/x-affine-spreadsheet';
const tableCellTag = 'affine-table-cell';

type CanvasRoot = HTMLElement & { gfx?: { viewport: CanvasViewport } };
type NativeTableCell = HTMLElement & {
  readonly?: boolean;
  text?: {
    length: number;
    toString(): string;
    replace(index: number, length: number, value: string): void;
  };
};
type Editor = Parameters<typeof sheetMap>[0];

let draggingEditor: Editor | undefined;
const canvasDropTargets = new WeakMap<
  Editor,
  { background: HTMLElement; place(x: number, y: number): void }
>();

type HandlePointer = Pick<
  PointerEvent,
  'pointerId' | 'pointerType' | 'clientX' | 'clientY' | 'isPrimary'
> & { currentTarget: HTMLButtonElement };

export function spreadsheetDragAttributes(editor: Editor) {
  let touch: { id: number; x: number; y: number; moved: boolean } | undefined;
  let suppressClick = false;

  function finishTouch({ pointerId, currentTarget }: HandlePointer) {
    if (touch?.id !== pointerId) return false;
    suppressClick = touch.moved;
    touch = undefined;
    delete currentTarget.dataset.spreadsheetTouchDragging;
    return suppressClick;
  }

  return {
    draggable: true,
    get title() {
      return I18n['com.affine.spreadsheet.canvas.drag']();
    },
    'data-spreadsheet-drag-handle': 'true',
    get 'data-spreadsheet-label'() {
      return I18n['com.affine.spreadsheet.name']();
    },
    onDragStart(event: Pick<DragEvent, 'dataTransfer' | 'preventDefault'>) {
      if (touch) {
        event.preventDefault();
        return;
      }
      const { dataTransfer } = event;
      if (!dataTransfer) return;
      dataTransfer.setData(spreadsheetDragType, 'spreadsheet');
      dataTransfer.effectAllowed = 'copy';
      draggingEditor = editor;
    },
    onDragEnd() {
      if (draggingEditor === editor) draggingEditor = undefined;
    },
    onPointerDown(event: HandlePointer) {
      if (!event.isPrimary) return;
      suppressClick = false;
      const { pointerId, pointerType, currentTarget, clientX, clientY } = event;
      if (pointerType === 'mouse') return;
      touch = { id: pointerId, x: clientX, y: clientY, moved: false };
      currentTarget.setPointerCapture(pointerId);
    },
    onPointerMove({
      pointerId,
      currentTarget,
      clientX,
      clientY,
    }: HandlePointer) {
      if (touch?.id !== pointerId) return;
      if (!touch.moved && Math.hypot(clientX - touch.x, clientY - touch.y) < 8)
        return;
      touch.moved = true;
      currentTarget.dataset.spreadsheetTouchDragging = 'true';
      currentTarget.style.setProperty('--spreadsheet-drag-x', `${clientX}px`);
      currentTarget.style.setProperty('--spreadsheet-drag-y', `${clientY}px`);
    },
    onPointerUp(event: HandlePointer) {
      if (!finishTouch(event)) return;
      const { clientX, clientY } = event;
      const target = canvasDropTargets.get(editor);
      if (
        target?.background.contains(document.elementFromPoint(clientX, clientY))
      )
        target.place(clientX, clientY);
    },
    onPointerCancel: finishTouch,
    onLostPointerCapture: finishTouch,
    onClickCapture(
      event: Pick<MouseEvent, 'detail' | 'preventDefault' | 'stopPropagation'>
    ) {
      if (!suppressClick || !event.detail) return;
      suppressClick = false;
      event.preventDefault();
      event.stopPropagation();
    },
  };
}

function spreadsheetButton(label: string, className = 'spreadsheet-action') {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = className;
  button.textContent = label;
  button.contentEditable = 'false';
  return button;
}

function stopEditorEvents(container: HTMLElement, types: string[]) {
  for (const type of types) {
    container.addEventListener(type, event => event.stopPropagation());
  }
}

function readPlacement(map: SheetMap): Placement | undefined {
  const raw = map.get(canvasPlacementKey);
  if (!raw) return undefined;
  try {
    const { x, y, width, height } = JSON.parse(raw);
    if (
      [x, y, width, height].every(Number.isFinite) &&
      width >= 300 &&
      height >= 180
    )
      return { x, y, width, height };
  } catch {
    // Ignore invalid placement data.
  }
  return undefined;
}

function mountCanvasSpreadsheet(
  background: HTMLElement,
  viewport: CanvasViewport,
  editor: Editor,
  readonly: boolean,
  openSheet: (cell?: string) => void
) {
  const map = sheetMap(editor);
  const layer = document.createElement('div');
  layer.className = 'spreadsheet-canvas-layer';

  const card = document.createElement('section');
  card.className = 'spreadsheet-canvas-card';
  card.setAttribute('aria-label', I18n['com.affine.spreadsheet.canvas.grid']());

  const grip = document.createElement('span');
  grip.className = 'spreadsheet-canvas-grip';
  grip.title = I18n['com.affine.spreadsheet.canvas.move']();
  grip.textContent = '⠿';
  const open = spreadsheetButton('↗');
  open.setAttribute('aria-label', I18n['com.affine.spreadsheet.open']());
  open.title = I18n['com.affine.spreadsheet.open-tab']();
  open.onclick = () => openSheet();
  const remove = spreadsheetButton('×');
  remove.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.canvas.remove']()
  );
  remove.onclick = () => map.delete(canvasPlacementKey);
  const grid = document.createElement('div');
  grid.className = 'spreadsheet-canvas-grid';
  const resize = document.createElement('div');
  resize.className = 'spreadsheet-canvas-resize';
  resize.title = I18n['com.affine.spreadsheet.canvas.resize']();
  card.append(grid);
  if (!readonly) card.append(resize);
  layer.append(card);
  background.append(layer);

  stopEditorEvents(layer, [
    'pointerdown',
    'pointermove',
    'pointerup',
    'mousedown',
    'mouseup',
    'click',
    'dblclick',
    'keydown',
    'keyup',
    'beforeinput',
    'copy',
    'cut',
    'paste',
    'wheel',
    'touchstart',
    'touchmove',
    'touchend',
  ]);

  let placement = readPlacement(map);
  let unmountGrid: (() => void) | undefined;

  function layout() {
    card.hidden = !placement;
    if (!placement) {
      unmountGrid?.();
      unmountGrid = undefined;
      return;
    }
    positionCanvasCard(layer, card, viewport, placement);
    unmountGrid ??= mountSpreadsheet(grid, map, readonly, {
      compact: { grip, actions: readonly ? [open] : [open, remove] },
    });
  }

  function storePlacement(next: Placement) {
    map.set(canvasPlacementKey, JSON.stringify(next));
  }

  function acceptDrag(event: DragEvent) {
    if (
      draggingEditor !== editor ||
      !event.dataTransfer?.types.includes(spreadsheetDragType)
    )
      return false;
    event.preventDefault();
    event.stopPropagation();
    event.dataTransfer.dropEffect = 'copy';
    return true;
  }

  function placeSpreadsheet(clientX: number, clientY: number) {
    const [x, y] = viewport.toModelCoordFromClientCoord([clientX, clientY]);
    const bounds = layer.getBoundingClientRect();
    const zoom = Math.max(0.65, viewport.zoom * (viewport.viewScale ?? 1));
    storePlacement({
      x,
      y,
      width:
        placement?.width ??
        Math.max(300, Math.min(610, (bounds.width * 0.72) / zoom)),
      height:
        placement?.height ??
        Math.max(180, Math.min(350, (bounds.height * 0.66) / zoom)),
    });
  }

  function dropSpreadsheet(event: DragEvent) {
    if (!acceptDrag(event)) return;
    draggingEditor = undefined;
    placeSpreadsheet(event.clientX, event.clientY);
  }

  // Preview movement in canvas coordinates so zoom does not change drag speed.
  // Persist once on pointer-up and restore the saved placement on cancellation.
  function captureDrag(handle: HTMLElement, resizing: boolean) {
    let drag:
      | { pointer: number; from: Position; original: Placement }
      | undefined;
    handle.onpointerdown = event => {
      if (
        !placement ||
        event.button !== 0 ||
        (event.target as Element).closest('button')
      )
        return;
      drag = {
        pointer: event.pointerId,
        from: viewport.toModelCoordFromClientCoord([
          event.clientX,
          event.clientY,
        ]),
        original: placement,
      };
      handle.setPointerCapture(event.pointerId);
      event.preventDefault();
    };
    handle.onpointermove = event => {
      if (!drag || drag.pointer !== event.pointerId) return;
      const [x, y] = viewport.toModelCoordFromClientCoord([
        event.clientX,
        event.clientY,
      ]);
      const dx = x - drag.from[0];
      const dy = y - drag.from[1];
      const { original } = drag;
      placement = resizing
        ? {
            ...original,
            width: Math.max(300, original.width + dx),
            height: Math.max(180, original.height + dy),
          }
        : { ...original, x: original.x + dx, y: original.y + dy };
      layout();
    };
    handle.onpointerup = event => {
      if (!drag || drag.pointer !== event.pointerId) return;
      const original = drag.original;
      drag = undefined;
      if (placement && placement !== original && map.has(canvasPlacementKey))
        storePlacement(placement);
    };
    handle.onlostpointercapture = () => {
      if (!drag) return;
      drag = undefined;
      placement = readPlacement(map);
      layout();
    };
  }
  const dropTarget = { background, place: placeSpreadsheet };
  if (!readonly) {
    canvasDropTargets.set(editor, dropTarget);
    background.addEventListener('dragover', acceptDrag, true);
    background.addEventListener('drop', dropSpreadsheet, true);
    captureDrag(grip, false);
    captureDrag(resize, true);
  } else {
    grip.hidden = true;
  }
  const onPlacementChange = (event: { keysChanged: Set<string> }) => {
    if (!event.keysChanged.has(canvasPlacementKey)) return;
    placement = readPlacement(map);
    layout();
  };
  const subscription = viewport.viewportUpdated.subscribe(layout);
  map.observe(onPlacementChange);
  layout();

  return () => {
    if (canvasDropTargets.get(editor) === dropTarget)
      canvasDropTargets.delete(editor);
    background.removeEventListener('dragover', acceptDrag, true);
    background.removeEventListener('drop', dropSpreadsheet, true);
    subscription.unsubscribe();
    map.unobserve(onPlacementChange);
    unmountGrid?.();
    layer.remove();
  };
}

function referencedCell(text: string) {
  const cell = /^=TABLEUR\(\s*([A-Z]{1,3}[0-9]+)\s*\)$/i
    .exec(text.trim())?.[1]
    .toUpperCase();
  return cell && coordinates(cell) ? cell : undefined;
}

function mountSpreadsheetReferences(
  root: HTMLElement,
  map: SheetMap,
  readonly: boolean,
  openSheet: (cell: string) => void
) {
  const previews = new Map<NativeTableCell, HTMLButtonElement>();
  const action = spreadsheetButton('↗', 'spreadsheet-reference-edit');
  action.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.link.action']()
  );
  action.title = I18n['com.affine.spreadsheet.link.edit']();
  let active: NativeTableCell | undefined;

  const picker = document.createElement('dialog');
  picker.className = 'spreadsheet-reference-picker';
  picker.contentEditable = 'false';
  const form = document.createElement('form');
  const label = document.createElement('label');
  label.textContent = I18n['com.affine.spreadsheet.link.cell']();
  const input = document.createElement('input');
  input.placeholder = 'A1';
  input.autocomplete = 'off';
  input.spellcheck = false;
  input.required = true;
  label.append(input);
  const cancel = spreadsheetButton(I18n['Cancel']());
  cancel.onclick = () => picker.close();
  const unlink = spreadsheetButton(
    I18n['com.affine.spreadsheet.link.remove']()
  );
  const submit = spreadsheetButton(
    I18n['com.affine.spreadsheet.link.confirm']()
  );
  submit.type = 'submit';
  const controls = document.createElement('div');
  controls.append(cancel, unlink, submit);
  form.append(label, controls);
  picker.append(form);
  stopEditorEvents(action, ['pointerdown', 'mousedown', 'click', 'keydown']);
  stopEditorEvents(picker, ['keydown', 'beforeinput', 'paste', 'click']);

  function updateText(value: string) {
    const text =
      active?.isConnected && !active.readonly ? active.text : undefined;
    if (text) text.replace(0, text.length, value);
    picker.close();
    scheduleRefresh();
  }

  unlink.onclick = () => updateText('');
  input.oninput = () => input.setCustomValidity('');
  form.onsubmit = event => {
    event.preventDefault();
    const cell = input.value.trim().toUpperCase();
    if (!coordinates(cell)) {
      input.setCustomValidity(I18n['com.affine.spreadsheet.link.address']());
      input.reportValidity();
      return;
    }
    updateText(`=TABLEUR(${cell})`);
  };
  action.onclick = () => {
    const text = active?.text;
    if (!text || active?.readonly) return;
    if (!picker.isConnected) root.append(picker);
    const cell = referencedCell(text.toString());
    input.value = cell ?? '';
    input.setCustomValidity('');
    unlink.hidden = !cell;
    picker.showModal();
    input.select();
  };

  function setActive(event: Event) {
    if (picker.open || !(event.target instanceof Element)) return;
    const targetCell = event.target.closest<NativeTableCell>(tableCellTag);
    const cell =
      targetCell?.closest('affine-page-root') === root ? targetCell : null;
    if (cell === active) return;
    const td = cell?.querySelector('td');
    action.remove();
    active = cell ?? undefined;
    if (cell?.text && !cell.readonly) td?.append(action);
  }

  function removePreview(cell: NativeTableCell) {
    previews.get(cell)?.remove();
    cell.classList.remove('spreadsheet-reference-cell');
    previews.delete(cell);
  }

  // Keep the reference expression in the table model. Only its DOM preview
  // displays the calculated value, so edits and copies retain the link.
  function refreshReferences() {
    const calculate = calculateSheet(map);
    for (const cell of previews.keys()) {
      if (!root.contains(cell)) removePreview(cell);
    }
    for (const cell of root.querySelectorAll<NativeTableCell>(tableCellTag)) {
      if (cell.closest('affine-page-root') !== root) continue;
      const id = cell.text && referencedCell(cell.text.toString());
      const td = cell.querySelector('td');
      if (!id || !td) {
        removePreview(cell);
        continue;
      }

      let display = previews.get(cell);
      if (!display) {
        display = spreadsheetButton('', 'spreadsheet-reference-value');
        stopEditorEvents(display, [
          'pointerdown',
          'mousedown',
          'click',
          'keydown',
        ]);
        previews.set(cell, display);
      }
      if (display.parentElement !== td) td.append(display);
      cell.classList.add('spreadsheet-reference-cell');
      const value = calculate(id);
      const label = I18n['com.affine.spreadsheet.link.open']({ address: id });
      if (display.textContent !== (value || id))
        display.textContent = value || id;
      display.title = label;
      display.setAttribute('aria-label', value ? `${value}. ${label}` : label);
      display.onclick = () => openSheet(id);
    }
  }

  let pending: number | undefined;
  function scheduleRefresh() {
    pending ??= requestAnimationFrame(() => {
      pending = undefined;
      refreshReferences();
    });
  }

  const observer = new MutationObserver(changes => {
    if (
      changes.some(({ target, addedNodes, removedNodes }) => {
        const element =
          target instanceof Element ? target : target.parentElement;
        return (
          !!element?.closest('affine-table') ||
          [...addedNodes, ...removedNodes].some(
            node =>
              node instanceof Element &&
              (node.matches(tableCellTag) || node.querySelector(tableCellTag))
          )
        );
      })
    )
      scheduleRefresh();
  });
  observer.observe(root, {
    subtree: true,
    childList: true,
    characterData: true,
  });

  if (!readonly) {
    root.addEventListener('pointerover', setActive);
    root.addEventListener('pointerdown', setActive);
    root.addEventListener('focusin', setActive);
  }
  const onCellChange = (event: { keysChanged: Set<string> }) => {
    if ([...event.keysChanged].some(key => coordinates(key))) scheduleRefresh();
  };
  map.observe(onCellChange);
  refreshReferences();

  return () => {
    observer.disconnect();
    if (pending !== undefined) cancelAnimationFrame(pending);
    map.unobserve(onCellChange);
    root.removeEventListener('pointerover', setActive);
    root.removeEventListener('pointerdown', setActive);
    root.removeEventListener('focusin', setActive);
    action.remove();
    picker.remove();
    for (const cell of previews.keys()) removePreview(cell);
  };
}

export function mountSpreadsheetIntegrations(
  anchor: HTMLElement,
  editor: Editor,
  mode: string,
  readonly: boolean,
  placement: ChartPlacementActions = {}
) {
  const parent = anchor.parentElement;
  if (!parent) return;
  const map = sheetMap(editor);
  const openSheet = (cell?: string) => setSheetOpen(editor, true, cell);
  let attached: HTMLElement | null = null;
  let unmount: (() => void) | undefined;

  function attach() {
    const editorRoot = anchor.nextElementSibling;
    if (mode === 'edgeless') {
      const canvas = editorRoot?.querySelector<CanvasRoot>(
        'affine-edgeless-root'
      );
      const background = canvas?.querySelector<HTMLElement>(
        '.edgeless-background'
      );
      if (background === attached) return;
      unmount?.();
      const viewport = canvas?.gfx?.viewport;
      attached = background && viewport ? background : null;
      if (background && viewport) {
        const disposeSheet = mountCanvasSpreadsheet(
          background,
          viewport,
          editor,
          readonly,
          openSheet
        );
        const disposeCharts = mountCanvasCharts(
          background,
          viewport,
          map,
          readonly,
          placement
        );
        unmount = () => {
          disposeSheet();
          disposeCharts();
        };
      } else {
        unmount = undefined;
      }
    } else {
      const page =
        editorRoot?.querySelector<HTMLElement>('affine-page-root') ?? null;
      if (page === attached) return;
      unmount?.();
      attached = page;
      unmount = page
        ? mountSpreadsheetReferences(page, map, readonly, openSheet)
        : undefined;
    }
  }

  const observer = new MutationObserver(() => {
    if (!attached || !anchor.nextElementSibling?.contains(attached)) attach();
  });
  observer.observe(parent, { childList: true, subtree: true });
  attach();
  return () => {
    observer.disconnect();
    unmount?.();
  };
}

import { I18n } from '@affine/i18n';

import { mountCanvasCharts, placeSheetChart } from './canvas-charts';
import {
  isSheetCheckboxKey,
  setSheetCell,
  sheetCheckboxState,
  toggleSheetCheckbox,
} from './cell-checkbox';
import { chartPng, renderChart } from './chart-image';
import { chartsIn, chartSnapshot, createSheetChart } from './chart-model';
import { type ChartPlacementActions, mountChartDialog } from './chart-panel';
import { openCsvPaste } from './csv-paste';
import { applyCellStyle, isCellStyleKey } from './format';
import { mountFormatToolbar } from './format-toolbar';
import { mountFormulaCompletion } from './formula-completion';
import { createGridWindow } from './grid-window';
import {
  address,
  calculateSheet,
  coordinates,
  defaultViewKey,
  sheetColumns,
  type SheetMap,
  sheetRows,
} from './model';

type GridTag =
  | 'section'
  | 'header'
  | 'h2'
  | 'button'
  | 'form'
  | 'span'
  | 'input'
  | 'div'
  | 'footer';

function element<K extends GridTag>(tag: K, className?: string, text?: string) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text) node.textContent = text;
  return node;
}

export type SpreadsheetViewport = {
  cell: string;
  top: number;
  left: number;
};

export function mountSpreadsheet(
  host: HTMLElement,
  map: SheetMap,
  readonly: boolean,
  options: ChartPlacementActions & {
    compact?: { grip: HTMLElement; actions: HTMLElement[] };
    initialCell?: string;
    savedViewport?: SpreadsheetViewport;
    onViewportChange?: (state: SpreadsheetViewport) => void;
  } = {}
) {
  const surface = element('section', 'affine-prototype-spreadsheet');
  surface.setAttribute('aria-label', I18n['com.affine.spreadsheet.document']());
  const gridWindow = createGridWindow(renderWindow);
  const { viewport, grid, cells, chartViewport } = gridWindow;

  const controls = element('header', 'spreadsheet-controls');
  const title = element(
    'h2',
    'spreadsheet-title',
    I18n['com.affine.spreadsheet.name']()
  );
  const actions = element('div', 'spreadsheet-actions');
  const openDefault = element('button', 'spreadsheet-action');
  openDefault.type = 'button';
  openDefault.disabled = readonly;
  openDefault.title = I18n['com.affine.spreadsheet.default-hint']();
  openDefault.onclick = () => {
    if (map.get(defaultViewKey) === 'sheet') map.delete(defaultViewKey);
    else map.set(defaultViewKey, 'sheet');
  };
  controls.append(title, actions);
  actions.append(openDefault);
  const destinations: Parameters<typeof mountChartDialog>[1] = [
    {
      label: I18n['com.affine.spreadsheet.name'](),
      place: key => placeSheetChart(map, key, chartViewport, viewport),
    },
  ];
  if (options.placeInNote) {
    destinations.push({
      label: I18n['com.affine.spreadsheet.page'](),
      place: options.placeInNote,
    });
  }
  if (options.placeChart) {
    destinations.push({
      label: I18n['com.affine.spreadsheet.canvas.name'](),
      place: options.placeChart,
    });
  }
  const insertChartImage = options.insertChartImage;
  if (insertChartImage) {
    destinations.push({
      label: I18n['com.affine.spreadsheet.image-on-page'](),
      async place(key) {
        const found = chartsIn(map).find(chart => chart.key === key);
        if (!found)
          throw new Error(I18n['com.affine.spreadsheet.chart.unavailable']());
        const snapshot = chartSnapshot(found.chart, calculateSheet(map));
        const image = await chartPng(renderChart(snapshot));
        await insertChartImage(
          image,
          snapshot.title || I18n['com.affine.spreadsheet.chart.name']()
        );
      },
    });
  }
  const chartDialog =
    !options.compact && !readonly ? mountChartDialog(map, destinations) : null;
  if (chartDialog) {
    const insert = element(
      'button',
      'spreadsheet-action',
      I18n['com.affine.spreadsheet.chart.insert']()
    );
    insert.type = 'button';
    insert.classList.add('spreadsheet-primary-action');
    insert.onclick = () => {
      const create = () =>
        placeSheetChart(map, createSheetChart(map), chartViewport, viewport);
      if (map.doc) map.doc.transact(create);
      else create();
    };
    const library = element(
      'button',
      'spreadsheet-action',
      I18n['com.affine.spreadsheet.library']()
    );
    library.type = 'button';
    library.onclick = () => chartDialog.show();
    actions.append(insert, library);
  }

  const formula = element('form', 'spreadsheet-formula');
  const selectedAddress = element('input', 'spreadsheet-address');
  selectedAddress.value = 'A1';
  selectedAddress.title = I18n['com.affine.spreadsheet.go-to']();
  selectedAddress.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.go-to']()
  );
  selectedAddress.maxLength = 10;
  selectedAddress.autocomplete = 'off';
  selectedAddress.spellcheck = false;
  selectedAddress.enterKeyHint = 'go';
  const formulaLabel = element('span', 'spreadsheet-fx', 'ƒx');
  const formulaInput = element('input');
  formulaInput.placeholder = I18n['com.affine.spreadsheet.formula.input']();
  formulaInput.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.formula.input']()
  );
  formulaInput.autocomplete = 'off';
  formulaInput.enterKeyHint = 'done';
  formulaInput.spellcheck = false;
  formulaInput.readOnly = readonly;
  formula.append(selectedAddress, formulaLabel, formulaInput);

  const status = element('span', 'spreadsheet-cell-status');
  status.setAttribute('role', 'status');
  if (!readonly && !options.compact) {
    const paste = element(
      'button',
      'spreadsheet-action',
      I18n['com.affine.spreadsheet.csv.paste']()
    );
    paste.type = 'button';
    paste.onclick = () => {
      finish(true);
      openCsvPaste(surface, map, count => {
        status.textContent =
          count === 1
            ? I18n['com.affine.spreadsheet.csv.imported-one']()
            : I18n['com.affine.spreadsheet.csv.imported-many']({
                total: String(count),
              });
      });
    };
    actions.append(paste);
  }
  const checkboxAction = element(
    'button',
    'spreadsheet-action',
    I18n['com.affine.spreadsheet.checkbox.name']()
  );
  checkboxAction.type = 'button';
  checkboxAction.setAttribute('aria-pressed', 'false');

  const footer = element(
    'footer',
    'spreadsheet-footer',
    I18n['com.affine.spreadsheet.dimensions']()
  );
  let selection = { row: 0, column: 0 };
  let formulaEdited = false;
  let editing: HTMLInputElement | null = null;
  let editingAddress: string | null = null;
  let disposeCompletion: (() => void) | undefined;
  let calculate = calculateSheet(map);
  const currentAddress = () => address(selection.row, selection.column);
  const currentCell = () => cells.get(currentAddress());
  const raw = (key: string) => map.get(key) ?? '';

  const formatting = readonly
    ? null
    : mountFormatToolbar(map, currentAddress, currentCell, viewport);
  checkboxAction.onclick = () => {
    finish(true);
    const changed = toggleSheetCheckbox(map, currentAddress());
    status.textContent = changed
      ? ''
      : I18n['com.affine.spreadsheet.checkbox.invalid']();
    if (changed) currentCell()?.focus({ preventScroll: true });
  };
  if (options.compact) {
    formula.prepend(options.compact.grip);
    if (!readonly) {
      checkboxAction.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.checkbox.name']()
      );
      checkboxAction.textContent = '☑';
      formula.append(checkboxAction);
    }
    formula.append(...options.compact.actions);
  } else {
    if (!readonly) actions.append(checkboxAction);
    surface.append(controls);
  }
  if (!readonly) surface.append(status);
  const stage = element('div', 'spreadsheet-sheet-stage');
  stage.append(viewport);
  surface.append(formula, stage);
  if (!options.compact) surface.append(footer);
  const disposeFormula = readonly
    ? undefined
    : mountFormulaCompletion(surface, formulaInput);
  host.replaceChildren(surface);
  const disposeCharts = options.compact
    ? undefined
    : mountCanvasCharts(stage, chartViewport, map, readonly, options, 'sheet');

  function refreshCheckboxAction() {
    const checkbox = sheetCheckboxState(map, currentAddress()) !== undefined;
    checkboxAction.setAttribute('aria-pressed', String(checkbox));
    checkboxAction.title = checkbox
      ? I18n['com.affine.spreadsheet.checkbox.remove']()
      : I18n['com.affine.spreadsheet.checkbox.add']();
  }

  function renderCheckbox(
    cell: HTMLTableCellElement,
    id: string,
    checked: boolean
  ) {
    let input = cell.querySelector<HTMLInputElement>(
      '.spreadsheet-cell-checkbox'
    );
    if (!input) {
      input = element('input', 'spreadsheet-cell-checkbox');
      input.type = 'checkbox';
      input.tabIndex = -1;
      input.disabled = readonly;
      input.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.checkbox.address']({ address: id })
      );
      input.onchange = event => {
        const checkbox = event.currentTarget as HTMLInputElement;
        write(id, checkbox.checked ? 'VRAI' : 'FAUX');
      };
      cell.replaceChildren(input);
    }
    input.checked = checked;
    cell.title = checked
      ? I18n['com.affine.spreadsheet.checkbox.checked']()
      : I18n['com.affine.spreadsheet.checkbox.unchecked']();
    cell.setAttribute('aria-label', `${id}, ${cell.title}`);
  }

  function refresh() {
    for (const [id, cell] of cells) {
      // A remote change can refresh the grid while the user is still typing.
      // Keep the active editor mounted until it commits or cancels the draft.
      if (id === editingAddress) continue;
      const checked = sheetCheckboxState(map, id);
      if (checked !== undefined) {
        renderCheckbox(cell, id, checked);
        continue;
      }
      const value = calculate(id);
      if (
        !cell.firstElementChild &&
        cell.textContent === value &&
        cell.title === value
      )
        continue;
      cell.textContent = value;
      cell.title = value;
      cell.setAttribute('aria-label', value ? `${id}, ${value}` : id);
    }
    refreshCheckboxAction();
    if (document.activeElement !== formulaInput)
      formulaInput.value = raw(currentAddress());
    const isDefault = map.get(defaultViewKey) === 'sheet';
    openDefault.textContent = isDefault
      ? I18n['com.affine.spreadsheet.default-active']()
      : I18n['com.affine.spreadsheet.default']();
    openDefault.setAttribute('aria-pressed', String(isDefault));
  }

  function refreshFormats() {
    for (const [id, cell] of cells) applyCellStyle(cell, map, id);
    formatting?.refresh();
  }

  function write(key: string, value: string) {
    if (!readonly) setSheetCell(map, key, value);
  }

  function paintSelection() {
    const cell = currentCell();
    viewport.tabIndex = cell ? -1 : 0;
    if (cell) {
      cell.tabIndex = 0;
      cell.setAttribute('aria-selected', 'true');
    }
  }

  function renderWindow() {
    const focused = grid.contains(document.activeElement);
    if (!gridWindow.render(() => finish(true))) return;
    refresh();
    refreshFormats();
    paintSelection();
    if (focused) (currentCell() ?? viewport).focus({ preventScroll: true });
  }

  function saveViewport() {
    options.onViewportChange?.({
      cell: currentAddress(),
      top: viewport.scrollTop,
      left: viewport.scrollLeft,
    });
  }

  function select(
    position: typeof selection,
    { focus = true, align = false, reveal = true } = {}
  ) {
    formatting?.hide();
    const previous = currentCell();
    if (previous) {
      previous.tabIndex = -1;
      previous.removeAttribute('aria-selected');
    }
    selection = position;
    status.textContent = '';
    refreshCheckboxAction();
    selectedAddress.value = currentAddress();
    formulaInput.value = raw(currentAddress());
    if (reveal) gridWindow.reveal(position.row, position.column, align);
    saveViewport();
    renderWindow();
    paintSelection();
    formatting?.refresh();
    if (focus) (currentCell() ?? viewport).focus({ preventScroll: true });
  }

  function move(columns: number, rows: number) {
    select({
      row: Math.min(sheetRows - 1, Math.max(0, selection.row + rows)),
      column: Math.min(
        sheetColumns - 1,
        Math.max(0, selection.column + columns)
      ),
    });
  }

  function finish(save: boolean) {
    if (!editing || !editingAddress) return;
    const key = editingAddress;
    const value = editing.value;
    const input = editing;
    editing = null;
    editingAddress = null;
    disposeCompletion?.();
    disposeCompletion = undefined;
    input.remove();
    if (save) write(key, value);
    refresh();
  }

  function start(initial?: string) {
    if (readonly || editing) return;
    formatting?.hide();
    if (!currentCell()) select(selection, { focus: false });
    const cell = currentCell();
    if (!cell) return;
    editingAddress = currentAddress();
    const input = element('input', 'spreadsheet-cell-entry');
    input.value = initial ?? raw(editingAddress);
    input.setAttribute(
      'aria-label',
      I18n['com.affine.spreadsheet.edit-cell']({ address: editingAddress })
    );
    input.autocomplete = 'off';
    input.enterKeyHint = 'done';
    input.spellcheck = false;
    editing = input;
    applyCellStyle(input, map, editingAddress);
    cell.replaceChildren(input);
    disposeCompletion = mountFormulaCompletion(surface, input);
    input.onblur = () => finish(true);
    input.onkeydown = event => {
      event.stopPropagation();
      if (event.key === 'Escape') {
        event.preventDefault();
        finish(false);
        select(selection);
      } else if (event.key === 'Enter' || event.key === 'Tab') {
        event.preventDefault();
        const step = event.shiftKey ? -1 : 1;
        finish(true);
        move(event.key === 'Tab' ? step : 0, event.key === 'Enter' ? step : 0);
      }
    };
    input.focus({ preventScroll: true });
    const end = input.value.length;
    input.setSelectionRange(end, end);
    if (initial?.startsWith('=')) input.dispatchEvent(new Event('input'));
  }

  formula.onsubmit = event => {
    event.preventDefault();
    if (document.activeElement === selectedAddress) {
      const position = coordinates(selectedAddress.value.trim().toUpperCase());
      if (!position) {
        selectedAddress.setCustomValidity(
          I18n['com.affine.spreadsheet.invalid-address']()
        );
        selectedAddress.reportValidity();
        return;
      }
      select(position, { align: true });
      return;
    }
    if (formulaEdited) write(currentAddress(), formulaInput.value);
    formulaEdited = false;
    move(0, 1);
  };
  selectedAddress.onkeydown = event => {
    event.stopPropagation();
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      formula.requestSubmit();
    }
  };
  selectedAddress.oninput = () => selectedAddress.setCustomValidity('');
  selectedAddress.onfocus = () => {
    formatting?.hide();
    selectedAddress.select();
  };
  selectedAddress.onblur = () => {
    selectedAddress.setCustomValidity('');
    selectedAddress.value = currentAddress();
  };

  formulaInput.onkeydown = event => {
    event.stopPropagation();
    if (event.key === 'Enter' && !event.isComposing) {
      event.preventDefault();
      formula.requestSubmit();
    } else if (event.key === 'Escape') {
      event.preventDefault();
      formulaEdited = false;
      formulaInput.value = raw(currentAddress());
      select(selection);
    }
  };
  formulaInput.oninput = () => {
    formulaEdited = true;
  };
  formulaInput.onblur = () => {
    if (formulaEdited) write(currentAddress(), formulaInput.value);
    formulaEdited = false;
  };
  formulaInput.onfocus = () => {
    formatting?.hide();
    formulaInput.value = raw(currentAddress());
  };

  function cellFrom(target: EventTarget | null) {
    const node =
      target instanceof Element ? target.closest('td[data-address]') : null;
    return coordinates((node as HTMLElement | null)?.dataset.address ?? '');
  }

  grid.onclick = event => {
    if (event.target === editing) return;
    const pos = cellFrom(event.target);
    if (pos) {
      finish(true);
      select(pos);
      if (!(event.target instanceof HTMLInputElement)) formatting?.show();
    }
  };
  grid.oncontextmenu = event => {
    const pos = cellFrom(event.target);
    if (!pos || !formatting || event.target === editing) return;
    event.preventDefault();
    finish(true);
    select(pos);
    formatting.show();
  };
  grid.ondblclick = event => {
    if (
      event.target instanceof Element &&
      event.target.closest('.spreadsheet-cell-checkbox')
    )
      return;
    if (cellFrom(event.target)) start();
  };
  viewport.onkeydown = event => {
    if (
      event.target === editing ||
      event.isComposing ||
      event.metaKey ||
      event.ctrlKey
    )
      return;
    if (
      formatting &&
      (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
    ) {
      event.preventDefault();
      formatting.show(true);
      return;
    }
    const directions: Record<string, [number, number]> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
      Tab: [event.shiftKey ? -1 : 1, 0],
    };
    const direction = directions[event.key];
    if (
      event.key === 'Tab' &&
      (event.shiftKey
        ? selection.row === 0 && selection.column === 0
        : selection.row === sheetRows - 1 &&
          selection.column === sheetColumns - 1)
    )
      return;
    if (event.key === 'Tab') {
      const next =
        selection.row * sheetColumns +
        selection.column +
        (event.shiftKey ? -1 : 1);
      select({
        row: Math.floor(next / sheetColumns),
        column: next % sheetColumns,
      });
    } else if (direction) move(...direction);
    else if (event.key === ' ' || event.key === 'Enter') {
      const checked = sheetCheckboxState(map, currentAddress());
      if (checked !== undefined)
        write(currentAddress(), checked ? 'FAUX' : 'VRAI');
      else if (event.key === 'Enter') start();
      else start(event.key);
    } else if (event.key === 'F2') start();
    else if (event.key === 'Backspace' || event.key === 'Delete')
      write(currentAddress(), '');
    else if (event.key.length === 1) start(event.key);
    else return;
    event.preventDefault();
    event.stopPropagation();
  };

  viewport.oncopy = event => {
    if (event.target === editing || !event.clipboardData) return;
    event.preventDefault();
    event.clipboardData.setData('text/plain', raw(currentAddress()));
  };

  viewport.onpaste = event => {
    if (event.target === editing || readonly || !event.clipboardData) return;
    const text = event.clipboardData.getData('text/plain');
    const startAt = coordinates(currentAddress());
    if (!startAt) return;
    const rows = text.replace(/\r\n?/g, '\n').replace(/\n$/, '').split('\n');
    const paste = () =>
      rows.slice(0, sheetRows - startAt.row).forEach((line, i) => {
        line
          .split('\t')
          .slice(0, sheetColumns - startAt.column)
          .forEach((value, j) => {
            write(address(startAt.row + i, startAt.column + j), value);
          });
      });
    event.preventDefault();
    if (map.doc) map.doc.transact(paste);
    else paste();
  };

  const onSheetChange = (event: { keysChanged: Set<string> }) => {
    const keys = [...event.keysChanged];
    const changedCells = keys.some(key => coordinates(key));
    if (changedCells) calculate = calculateSheet(map);
    if (
      changedCells ||
      keys.some(isSheetCheckboxKey) ||
      keys.includes(defaultViewKey)
    )
      refresh();
    if (keys.some(isCellStyleKey)) refreshFormats();
  };
  map.observe(onSheetChange);
  const startAt = options.initialCell
    ? coordinates(options.initialCell)
    : undefined;
  const saved = options.savedViewport;
  const savedCell = saved && coordinates(saved.cell);
  if (!startAt && saved && savedCell) {
    viewport.scrollTop = saved.top;
    viewport.scrollLeft = saved.left;
    // Revealing the selection would undo the exact scroll offsets just restored.
    select(savedCell, { focus: false, reveal: false });
  } else {
    select(startAt ?? selection, { focus: false, align: Boolean(startAt) });
  }
  if (options.onViewportChange) {
    viewport.addEventListener('scroll', saveViewport, { passive: true });
  }
  return () => {
    viewport.removeEventListener('scroll', saveViewport);
    if (editing) finish(true);
    if (formulaEdited) write(currentAddress(), formulaInput.value);
    map.unobserve(onSheetChange);
    disposeCharts?.();
    gridWindow.dispose();
    chartDialog?.dispose();
    formatting?.dispose();
    disposeFormula?.();
    host.replaceChildren();
  };
}

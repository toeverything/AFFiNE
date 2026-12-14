// @vitest-environment happy-dom

import { describe, expect, it, vi } from 'vitest';
import { Doc } from 'yjs';

import { setSheetCell } from './cell-checkbox';
import { chartFiltersForm } from './chart-filters-form';
import { renderChart } from './chart-image';
import { expandChart } from './chart-interaction';
import { chartsIn } from './chart-model';
import { mountChartDialog } from './chart-panel';
import { NotesChartView } from './chart-view';
import { mountSpreadsheet } from './grid';
import { defaultViewKey, sheetMap } from './model';

vi.unstubAllGlobals();
customElements.define('affine-chart-view', NotesChartView);

describe('spreadsheet grid', () => {
  it('updates formulas and retains values when the view is mounted again', () => {
    const host = document.createElement('div');
    document.body.append(host);
    const map = sheetMap({ doc: { yDoc: new Doc() } });
    const dispose = mountSpreadsheet(host, map, false);
    const cell = (address: string) =>
      host.querySelector<HTMLElement>(`[data-address="${address}"]`)!;
    const field = host.querySelector<HTMLInputElement>(
      'input[aria-label="Value or formula"]'
    )!;
    const submit = (address: string, value: string) => {
      cell(address).click();
      field.focus();
      field.value = value;
      field.dispatchEvent(new Event('input'));
      field.form!.dispatchEvent(new Event('submit', { cancelable: true }));
    };

    submit('A1', '3');
    submit('A2', '7');
    submit('A3', '=SOMME(A1:A2)');
    expect(cell('A3').textContent).toBe('10');
    expect(map.get('A3')).toBe('=SOMME(A1:A2)');

    host.querySelector<HTMLButtonElement>('button[aria-pressed]')!.click();
    expect(map.get(defaultViewKey)).toBe('sheet');
    dispose();

    const cleanup = mountSpreadsheet(host, map, true);
    expect(cell('A3').textContent).toBe('10');
    expect(
      host.querySelector<HTMLInputElement>(
        'input[aria-label="Value or formula"]'
      )?.readOnly
    ).toBe(true);
    cleanup();
    host.remove();
  });
  it('restores a saved selection unless an explicit cell was requested', () => {
    const host = document.createElement('div');
    document.body.append(host);
    const map = sheetMap({ doc: { yDoc: new Doc() } });
    const onViewportChange = vi.fn();
    const getAddress = () =>
      host.querySelector<HTMLInputElement>('input[aria-label="Go to cell"]')
        ?.value;

    const first = mountSpreadsheet(host, map, false, { onViewportChange });
    host.querySelector<HTMLElement>('[data-address="B2"]')!.click();
    const viewport = () =>
      host.querySelector<HTMLElement>('.spreadsheet-viewport')!;
    viewport().scrollTop = 137;
    viewport().scrollLeft = 246;
    viewport().dispatchEvent(new Event('scroll'));
    const savedViewport = onViewportChange.mock.lastCall![0];
    expect(savedViewport).toEqual({ cell: 'B2', top: 137, left: 246 });
    first();
    const second = mountSpreadsheet(host, map, false, { savedViewport });
    expect(getAddress()).toBe('B2');
    expect(viewport().scrollTop).toBe(137);
    expect(viewport().scrollLeft).toBe(246);
    second();
    const third = mountSpreadsheet(host, map, false, {
      savedViewport,
      initialCell: 'C3',
    });
    expect(getAddress()).toBe('C3');
    third();
    host.remove();
  });

  it('formats cells and inserts live charts in the sheet by default', async () => {
    const host = document.createElement('div');
    document.body.append(host);
    const doc = new Doc();
    const map = sheetMap({ doc: { yDoc: doc } });
    map.set('A1', 'Jan');
    map.set('A2', 'Fév');
    map.set('B1', '4');
    const placeChart = vi.fn();
    let dispose = mountSpreadsheet(host, map, false, { placeChart });
    try {
      const field = host.querySelector<HTMLInputElement>(
        'input[aria-label="Value or formula"]'
      )!;
      const cell = (address: string) =>
        host.querySelector<HTMLElement>(`[data-address="${address}"]`)!;
      const button = (text: string) =>
        [...host.querySelectorAll('button')].find(
          item => item.textContent === text
        )!;
      const enter = (value: string) => {
        field.value = value;
        field.setSelectionRange(value.length, value.length);
        field.dispatchEvent(new Event('input'));
      };
      cell('B2').click();
      field.focus();
      enter('=SO');
      expect(host.querySelector('[role="option"]')?.textContent).toContain(
        'SOMME'
      );
      field.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'Tab', cancelable: true })
      );
      expect(field.value).toBe('=SOMME()');
      expect(field.selectionStart).toBe(7);
      enter('=SOMME(B1;B1)');
      field.form!.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(cell('B2').textContent).toBe('8');

      cell('B2').click();
      const tool = document.querySelector<HTMLElement>(
        'editor-toolbar[aria-label="Cell formatting"]'
      )!;
      expect(tool.hidden).toBe(false);
      tool.querySelector<HTMLElement>('[aria-label="Bold"]')!.click();
      expect(cell('B2').style.fontWeight).toBe('700');
      expect(map.get('format:B2:bold')).toBe('1');
      expect(map.get('B2')).toBe('=SOMME(B1;B1)');
      tool
        .querySelector<HTMLElement>('[aria-label="Clear formatting"]')!
        .click();

      button('Insert chart').click();
      const [{ key, chart }] = chartsIn(map);
      expect(placeChart).not.toHaveBeenCalled();
      expect(chart.kind).toBe('range');
      expect(map.has(`sheet:${key}`)).toBe(true);
      expect(
        document.querySelector('.spreadsheet-chart-dialog[open]')
      ).toBeNull();
      const view = () => host.querySelector('affine-chart-view')!;
      const shadow = () => view().shadowRoot!;
      const svg = () => shadow().querySelector('svg[aria-label="Budget"]');
      await view().updateComplete;
      shadow()
        .querySelector<HTMLButtonElement>('[aria-label="Chart settings"]')!
        .click();
      const chartForm = document.querySelector<HTMLFormElement>(
        '.spreadsheet-chart-form'
      )!;
      const dataTab =
        chartForm.querySelector<HTMLButtonElement>('[role="tab"]')!;
      const styleTab = dataTab.nextElementSibling as HTMLButtonElement;
      expect(dataTab.getAttribute('aria-selected')).toBe('true');
      styleTab.click();
      chartForm.querySelector<HTMLButtonElement>('[data-type="area"]')!.click();
      expect(styleTab.getAttribute('aria-selected')).toBe('true');
      dataTab.click();
      const set = (name: string, value: string) => {
        const field = [...chartForm.querySelectorAll('input')].find(
          input => input.parentElement?.textContent === name
        )!;
        field.value = value;
        field.dispatchEvent(new Event('input', { bubbles: true }));
      };
      set('Chart title', 'Budget');
      set('Labels (optional)', 'A1:A2');
      set('Values', 'B1:B3');
      chartForm.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(chartForm.querySelector('[role="status"]')?.textContent).toContain(
        'same length'
      );
      expect(chartsIn(map)[0].chart).toEqual(chart);
      set('Values', 'B1:B2');
      set('Minimum', '0');
      set('Maximum', '12');
      set('Reference value', '6');
      set('Reference label', 'Cible');
      await Promise.resolve();
      const draft = document.querySelector(
        '.spreadsheet-chart-draft svg[aria-label="Budget"]'
      );
      expect(draft?.querySelector('polygon')).toBeTruthy();
      chartForm.dispatchEvent(new Event('submit', { cancelable: true }));
      await view().updateComplete;
      expect(svg()?.querySelector('polygon')).toBeTruthy();
      expect(svg()?.querySelector('[stroke-dasharray="5 4"]')).toBeTruthy();
      expect(svg()?.textContent).toContain('Cible');
      expect(svg()?.textContent).toContain('Fév · 8');
      const tabs = shadow().querySelectorAll<HTMLButtonElement>('[role="tab"]');
      tabs[1].click();
      await view().updateComplete;
      const source = shadow().querySelector<HTMLInputElement>(
        '[aria-label="Value · B1"]'
      )!;
      source.value = '5';
      source.dispatchEvent(new Event('change', { bubbles: true }));
      expect(map.get('B1')).toBe('5');
      tabs[0].click();
      await view().updateComplete;
      expect(svg()?.textContent).toContain('Fév · 10');

      expect(cell('B2').style.fontWeight).toBe('');
      expect(map.get('B2')).toBe('=SOMME(B1;B1)');
      button('Library').click();
      const library = document.querySelector<HTMLDialogElement>(
        '.spreadsheet-chart-dialog[open]'
      )!;
      const destination = [...library.querySelectorAll('select')].find(select =>
        select.parentElement?.textContent?.startsWith('Insert into')
      )!;
      destination.selectedIndex = 1;
      [...library.querySelectorAll('button')]
        .find(item => item.textContent === 'Place')!
        .click();
      expect(placeChart).toHaveBeenCalledWith(key);
      await Promise.resolve();

      dispose();
      dispose = mountSpreadsheet(host, map, true);
      await view().updateComplete;
      expect(svg()?.textContent).toContain('Fév · 10');
    } finally {
      dispose();
      doc.destroy();
      host.remove();
    }
  });
  it('toggles shared checkbox cells and calculates a conditional count from the formula bar', () => {
    const host = document.createElement('div');
    document.body.append(host);
    const doc = new Doc();
    const map = sheetMap({ doc: { yDoc: doc } });
    map.set('B1', 'À faire');
    let dispose = mountSpreadsheet(host, map, false);
    const cell = (id: string) =>
      host.querySelector<HTMLElement>(`[data-address="${id}"]`)!;
    const checkbox = () =>
      cell('A1').querySelector<HTMLInputElement>('input[type=checkbox]')!;
    const action = [...host.querySelectorAll('button')].find(
      item => item.textContent === 'Checkbox'
    )!;
    try {
      cell('B1').click();
      action.click();
      expect(map.get('B1')).toBe('À faire');
      cell('A1').click();
      action.click();
      expect(checkbox().checked).toBe(false);
      checkbox().click();
      expect(map.get('A1')).toBe('VRAI');

      cell('A2').click();
      expect(host.querySelector('.spreadsheet-function-menu')).toBeNull();
      expect(action.closest('header')).not.toBeNull();
      const formula = host.querySelector<HTMLInputElement>(
        'input[aria-label="Value or formula"]'
      )!;
      formula.value = '=NB.SI(A1; VRAI)';
      formula.dispatchEvent(new Event('input'));
      formula.form!.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(cell('A2').textContent).toBe('1');
      cell('A1').click();
      cell('A1').dispatchEvent(
        new KeyboardEvent('keydown', { key: ' ', bubbles: true })
      );
      expect(map.get('A1')).toBe('FAUX');
      expect(cell('A2').textContent).toBe('0');

      dispose();
      dispose = mountSpreadsheet(host, map, true);
      expect(checkbox().checked).toBe(false);
      expect(checkbox().disabled).toBe(true);
    } finally {
      dispose();
      host.remove();
      doc.destroy();
    }
  });
  it('jumps to the last address and edits it without rendering the whole sheet', () => {
    const host = document.createElement('div');
    document.body.append(host);
    const doc = new Doc();
    const map = sheetMap({ doc: { yDoc: doc } });
    const dispose = mountSpreadsheet(host, map, false);
    try {
      const field = host.querySelector<HTMLInputElement>(
        'input[aria-label="Go to cell"]'
      )!;
      field.focus();
      field.value = 'xfd1048576';
      field.form!.dispatchEvent(new Event('submit', { cancelable: true }));
      const last = host.querySelector<HTMLElement>(
        '[data-address="XFD1048576"]'
      );
      expect(last?.getAttribute('aria-selected')).toBe('true');
      expect(host.querySelector('[data-address="A1"]')).toBeNull();
      expect(host.querySelectorAll('td').length).toBeLessThan(400);
      expect(host.querySelector('table')?.getAttribute('aria-rowcount')).toBe(
        '1048577'
      );
      const formula = host.querySelector<HTMLInputElement>(
        'input[aria-label="Value or formula"]'
      )!;
      formula.focus();
      formula.value = '75';
      formula.dispatchEvent(new Event('input'));
      formula.form!.dispatchEvent(new Event('submit', { cancelable: true }));
      expect(map.get('XFD1048576')).toBe('75');
      expect(last?.textContent).toBe('75');
    } finally {
      dispose();
      doc.destroy();
      host.remove();
    }
  });
  it('limits the number of cells when the parent temporarily expands to the scroll track', () => {
    const host = document.createElement('div');
    document.body.append(host);
    const doc = new Doc();
    const height = vi
      .spyOn(HTMLElement.prototype, 'clientHeight', 'get')
      .mockReturnValue(8_000_000);
    const width = vi
      .spyOn(HTMLElement.prototype, 'clientWidth', 'get')
      .mockReturnValue(1_800_000);
    let dispose: (() => void) | undefined;
    try {
      dispose = mountSpreadsheet(host, sheetMap({ doc: { yDoc: doc } }), false);
      expect(host.querySelectorAll('td').length).toBeLessThan(1600);
      expect(host.querySelector('[data-address="A1"]')).toBeTruthy();
    } finally {
      dispose?.();
      height.mockRestore();
      width.mockRestore();
      doc.destroy();
      host.remove();
    }
  });
});

it('does not turn a plain edit into a checkbox after concurrent edits', () => {
  const doc = new Doc();
  const map = sheetMap({ doc: { yDoc: doc } });
  map.set('checkbox:A1', '1');
  map.set('A1', 'pending');
  setSheetCell(map, 'A1', '0');
  expect(map.get('A1')).toBe('0');
  expect(map.has('checkbox:A1')).toBe(false);
  doc.destroy();
});

it('refreshes a focused formula field until a local edit starts', () => {
  const host = document.createElement('div');
  document.body.append(host);
  const doc = new Doc();
  const map = sheetMap({ doc: { yDoc: doc } });
  const dispose = mountSpreadsheet(host, map, false);
  try {
    const input = host.querySelector<HTMLInputElement>(
      'input[aria-label="Value or formula"]'
    )!;
    input.focus();
    map.set('A1', '24');
    expect(input.value).toBe('24');
    input.value = '=SU';
    input.setSelectionRange(3, 3);
    input.dispatchEvent(new Event('input'));
    map.set('A1', '25');
    expect(input.value).toBe('=SU');
    input.setSelectionRange(0, 0);
    input.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Tab', cancelable: true })
    );
    expect(input.value).toBe('=SU');
  } finally {
    dispose();
    host.remove();
    doc.destroy();
  }
});

it('keeps a removed filter column unavailable until the user picks a replacement', () => {
  const ui = chartFiltersForm(false, () => {});
  ui.setFields([['a', 'Name']]);
  ui.set({ filters: [{ field: 'b', op: 'equals', value: 'Closed' }] });
  const field = ui.details.querySelector<HTMLSelectElement>('fieldset select')!;
  expect(field.value).toBe('b');
  expect(field.selectedOptions[0].disabled).toBe(true);
  expect(ui.read().filters?.[0].field).toBe('b');
  ui.setFields([
    ['a', 'Name'],
    ['b', 'Status'],
  ]);
  expect(field.value).toBe('b');
  expect(field.selectedOptions[0].disabled).toBe(false);
  field.value = 'a';
  expect(ui.read().filters?.[0].field).toBe('a');
});

it('refreshes formula previews and never recreates a concurrently removed chart', async () => {
  const doc = new Doc();
  const map = sheetMap({ doc: { yDoc: doc } });
  const options = {
    title: 'Attendance',
    type: 'bar' as const,
    labels: 'A2',
    values: 'B2',
  };
  map.set('A2', 'Feb');
  map.set('B1', '18');
  map.set('B2', '=B1');
  map.set('chart:test', JSON.stringify({ kind: 'range', options }));
  const dialog = mountChartDialog(map);
  try {
    dialog.show('chart:test', options);
    const form = document.querySelector<HTMLFormElement>(
      'dialog[open] .spreadsheet-chart-form'
    )!;
    const preview = document.querySelector(
      'dialog[open] .spreadsheet-chart-draft'
    )!;
    expect(preview.textContent).toContain('Feb · 18');
    map.set('B1', '24');
    form.dispatchEvent(new Event('input'));
    await Promise.resolve();
    expect(preview.textContent).toContain('Feb · 24');
    map.delete('chart:test');
    form.dispatchEvent(new Event('submit', { cancelable: true }));
    expect(form.querySelector('[role=status]')?.textContent).toContain(
      'unavailable'
    );
    expect(map.has('chart:test')).toBe(false);
  } finally {
    dialog.dispose();
    doc.destroy();
  }
});

it.each(['line', 'area'] as const)(
  'aligns %s markers for two series with the same category',
  type => {
    const svg = renderChart({
      title: 'Sales',
      type,
      points: [
        { label: 'Jan', value: 1, series: 'A' },
        { label: 'Jan', value: 2, series: 'B' },
        { label: 'Feb', value: 3, series: 'A' },
        { label: 'Feb', value: 4, series: 'B' },
      ],
    });
    const positions = [...svg.querySelectorAll('circle')].map(dot =>
      dot.getAttribute('cx')
    );
    expect(positions).toHaveLength(4);
    expect(positions[0]).toBe(positions[1]);
    expect(positions[2]).toBe(positions[3]);
    expect(positions[0]).not.toBe(positions[2]);
  }
);

it('keeps focus on a legend entry after a keyboard toggle', () => {
  expandChart(
    {
      title: 'Sales',
      type: 'line',
      points: [{ label: 'Jan', value: 1, series: 'Online' }],
    },
    new Set(),
    'Cell'
  );
  const dialog = document.querySelector<HTMLDialogElement>(
    'dialog.spreadsheet-chart-expanded'
  )!;
  const legend = () => dialog.querySelector<SVGElement>('g[aria-pressed]')!;
  try {
    legend().focus();
    legend().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
    expect(legend().getAttribute('aria-pressed')).toBe('false');
    expect(document.activeElement).toBe(legend());
  } finally {
    dialog.close();
  }
});

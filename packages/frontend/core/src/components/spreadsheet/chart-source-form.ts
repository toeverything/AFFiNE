import { I18n } from '@affine/i18n';

import { chartFieldGroup } from './chart-editor';
import {
  chartPointLimit,
  chartRangeLength,
  type ChartRangeSeries,
  chartSeriesLimit,
} from './chart-model';
import type { OwnChartRow } from './chart-own-data';

export const chartSourceNames = {
  get own() {
    return I18n['com.affine.spreadsheet.chart.source.own']();
  },
  get sheet() {
    return I18n['com.affine.spreadsheet.chart.source.sheet']();
  },
  get table() {
    return I18n['com.affine.spreadsheet.chart.source.table']();
  },
};

export function sourceSelector(
  mode: keyof typeof chartSourceNames,
  table: boolean
) {
  const control = document.createElement('select');
  control.className = 'spreadsheet-chart-source';
  for (const [value, label] of Object.entries(chartSourceNames)) {
    if (value !== 'table' || table) control.add(new Option(label, value));
  }
  control.value = mode;
  return control;
}

function button(text: string, click: () => void) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'spreadsheet-action';
  button.textContent = text;
  button.onclick = click;
  return button;
}

function input(value: string, maxLength: number) {
  const field = document.createElement('input');
  field.value = value;
  field.maxLength = maxLength;
  return field;
}

function labelled(label: string, field: HTMLInputElement) {
  const wrapper = document.createElement('label');
  const caption = document.createElement('span');
  caption.textContent = label;
  wrapper.append(caption, field);
  return wrapper;
}

export function ownChartForm() {
  const rows = document.createElement('tbody');
  const table = document.createElement('table');
  table.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.chart.own-data']()
  );
  const headings = table.createTHead().insertRow();
  for (const name of [
    I18n['com.affine.spreadsheet.chart.label'](),
    I18n['com.affine.spreadsheet.chart.value'](),
  ]) {
    const heading = document.createElement('th');
    heading.textContent = name;
    heading.scope = 'col';
    headings.append(heading);
  }
  table.append(rows);
  const scroll = document.createElement('div');
  scroll.className = 'spreadsheet-chart-own-table';
  scroll.append(table);
  let scatter = false;
  function updateLabels() {
    const x = scatter ? 'X' : I18n['com.affine.spreadsheet.chart.label']();
    const y = scatter ? 'Y' : I18n['com.affine.spreadsheet.chart.value']();
    headings.cells[0].textContent = x;
    headings.cells[1].textContent = y;
    for (const [index, row] of Array.from(rows.rows).entries()) {
      row.cells[0].firstElementChild?.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.row-field']({
          field: x,
          index: String(index + 1),
        })
      );
      row.cells[1].firstElementChild?.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.row-field']({
          field: y,
          index: String(index + 1),
        })
      );
    }
    add.disabled = rows.rows.length >= chartPointLimit;
  }
  function insert({ x, y }: OwnChartRow) {
    const row = rows.insertRow();
    const label = input(x, 100);
    const value = input(y, 60);
    value.inputMode = 'decimal';
    row.insertCell().append(label);
    row.insertCell().append(value);
    return label;
  }
  const add = button(I18n['com.affine.spreadsheet.chart.add-row'](), () => {
    if (rows.rows.length >= chartPointLimit) return;
    insert({ x: '', y: '' }).focus();
    updateLabels();
  });
  const node = chartFieldGroup(
    I18n['com.affine.spreadsheet.chart.own-values'](),
    scroll,
    add
  );
  return {
    node,
    set(values: OwnChartRow[]) {
      rows.replaceChildren();
      values.forEach(insert);
      updateLabels();
    },
    showXY(xy: boolean) {
      scatter = xy;
      updateLabels();
    },
    read(): OwnChartRow[] {
      return Array.from(rows.rows, row => {
        const [x, y] = row.querySelectorAll('input');
        return { x: x.value, y: y.value };
      });
    },
  };
}

export function chartSeriesForm(
  firstSeries: () => ChartRangeSeries,
  onChange: () => void
) {
  type SeriesFields = {
    group: HTMLElement;
    name: HTMLInputElement;
    x: HTMLInputElement;
    y: HTMLInputElement;
    remove: HTMLButtonElement;
  };
  let scatter = false;
  let entries: SeriesFields[] = [];
  const controls = document.createElement('div');
  const add = button(I18n['com.affine.spreadsheet.chart.add-series'](), () => {
    if (!entries.length) insert(firstSeries());
    const added = insert({ name: '', y: '' });
    update();
    onChange();
    added.name.focus();
  });
  const node = chartFieldGroup(
    I18n['com.affine.spreadsheet.chart.y-series'](),
    controls,
    add
  );
  function update() {
    add.disabled = entries.length >= chartSeriesLimit;
    entries.forEach(({ group, name, x, y, remove }, index) => {
      const position = index + 1;
      group.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.numbered-series']({
          index: String(position),
        })
      );
      name.placeholder = I18n['com.affine.spreadsheet.chart.numbered-series']({
        index: String(position),
      });
      name.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.series-name-index']({
          index: String(position),
        })
      );
      y.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.series-y-index']({
          index: String(position),
        })
      );
      x.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.series-x-index']({
          index: String(position),
        })
      );
      x.parentElement?.toggleAttribute('hidden', !scatter);
      remove.setAttribute(
        'aria-label',
        I18n['com.affine.spreadsheet.chart.remove-series']({
          index: String(position),
        })
      );
      remove.hidden = entries.length === 1;
    });
  }
  function insert(series: ChartRangeSeries) {
    const name = input(series.name, 100);
    const x = input(series.x ?? '', chartRangeLength);
    x.placeholder = I18n['com.affine.spreadsheet.chart.use-x']();
    const y = input(series.y, chartRangeLength);
    y.placeholder = I18n['com.affine.spreadsheet.chart.range-example']();
    for (const field of [x, y]) {
      field.autocomplete = 'off';
      field.autocapitalize = 'characters';
      field.spellcheck = false;
    }
    const remove = button(I18n['com.affine.spreadsheet.remove'](), () => {
      entries = entries.filter(entry => entry.group !== group);
      group.remove();
      update();
      onChange();
      add.focus();
    });
    const group = chartFieldGroup(
      '',
      labelled(I18n['com.affine.spreadsheet.chart.name-field'](), name),
      labelled(I18n['com.affine.spreadsheet.chart.y-range'](), y),
      labelled(I18n['com.affine.spreadsheet.chart.optional-x'](), x),
      remove
    );
    group.legend.remove();
    group.setAttribute('role', 'group');
    entries.push({ group, name, x, y, remove });
    controls.append(group);
    return { name };
  }
  return {
    node,
    hasSeries: () => entries.length > 0,
    showXY(xy: boolean) {
      scatter = xy;
      update();
    },
    set(series: ChartRangeSeries[] = []) {
      controls.replaceChildren();
      entries = [];
      series.forEach(insert);
      update();
    },
    read(): ChartRangeSeries[] | undefined {
      if (!entries.length) return;
      return entries.map(({ name, x, y }) => ({
        name: name.value.trim(),
        y: y.value.trim(),
        x: x.value.trim(),
      }));
    },
  };
}

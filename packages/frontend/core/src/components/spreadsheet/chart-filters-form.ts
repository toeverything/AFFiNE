import { I18n } from '@affine/i18n';

import {
  type ChartDataSettings,
  type ChartFilter,
  chartOperators,
} from './chart-settings';

// Restoring a deleted column must never silently retarget a saved chart.
export function setChartOptions(
  select: HTMLSelectElement,
  items: [string, string][],
  value?: string
) {
  select.replaceChildren(
    ...items.map(([id, label]) => {
      const option = document.createElement('option');
      option.value = id;
      option.textContent = label;
      return option;
    })
  );
  if (value === undefined) return;
  if (!items.some(([id]) => id === value)) {
    if (!value) return;
    const missing = document.createElement('option');
    missing.disabled = true;
    missing.value = value;
    missing.textContent = I18n['com.affine.spreadsheet.chart.missing-source']();
    select.prepend(missing);
  }
  select.value = value;
}

export function chartFiltersForm(sheet: boolean, update: () => void) {
  const details = document.createElement('details');
  details.className = 'spreadsheet-chart-section';
  const heading = document.createElement('summary');
  heading.textContent = I18n['com.affine.spreadsheet.chart.filters']();
  const body = document.createElement('div');
  body.className = 'spreadsheet-chart-fields';
  details.append(heading, body);
  const match = document.createElement('select');
  const modes = document.createElement('label');
  modes.append(I18n['com.affine.spreadsheet.chart.filter.show'](), match);
  const rules = document.createElement('div');
  rules.className = 'spreadsheet-chart-fields';
  const add = document.createElement('button');
  add.type = 'button';
  add.className = 'spreadsheet-action';
  add.textContent = I18n['com.affine.spreadsheet.chart.filter.add']();
  body.append(modes, rules, add);
  let fields: [string, string][] = [];
  const rows: {
    field: HTMLInputElement | HTMLSelectElement;
    operation: HTMLSelectElement;
    value: HTMLInputElement;
  }[] = [];

  setChartOptions(match, [
    ['all', I18n['com.affine.spreadsheet.chart.filter.all']()],
    ['any', I18n['com.affine.spreadsheet.chart.filter.any']()],
  ]);
  match.onchange = update;
  function insert(filter?: ChartFilter) {
    const box = document.createElement('fieldset');
    box.className = 'spreadsheet-chart-filter';
    const field = document.createElement(sheet ? 'input' : 'select');
    const operation = document.createElement('select');
    const value = document.createElement('input');
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.className = 'spreadsheet-action';
    remove.textContent = I18n['com.affine.spreadsheet.remove']();
    field.setAttribute(
      'aria-label',
      sheet
        ? I18n['com.affine.spreadsheet.chart.filter.range']()
        : I18n['com.affine.spreadsheet.chart.filter.column']()
    );
    if (field instanceof HTMLInputElement) {
      field.placeholder = I18n['com.affine.spreadsheet.chart.filter.example']();
      field.maxLength = 24;
      field.value = filter?.field ?? '';
    } else setChartOptions(field, fields, filter?.field);
    setChartOptions(operation, Object.entries(chartOperators), filter?.op);
    operation.setAttribute(
      'aria-label',
      I18n['com.affine.spreadsheet.chart.filter.condition']()
    );
    value.setAttribute(
      'aria-label',
      I18n['com.affine.spreadsheet.chart.filter.value']()
    );
    value.maxLength = 120;
    value.value = filter?.value ?? '';
    const row = { field, operation, value };
    rows.push(row);
    function updateRow() {
      value.hidden =
        operation.value === 'empty' || operation.value === 'filled';
      update();
    }
    field.onchange = operation.onchange = value.onchange = updateRow;
    remove.onclick = () => {
      rows.splice(rows.indexOf(row), 1);
      box.remove();
      add.disabled = false;
      update();
    };
    box.append(field, operation, value, remove);
    rules.append(box);
    add.disabled = rows.length >= 20;
    value.hidden = operation.value === 'empty' || operation.value === 'filled';
  }
  add.onclick = () => insert();
  return {
    details,
    read(): Pick<ChartDataSettings, 'filters' | 'match'> {
      return {
        match: match.value === 'any' ? 'any' : 'all',
        filters: rows
          .filter(row => row.field.value.trim())
          .map(({ field, operation, value }) => ({
            field: field.value.trim(),
            op: operation.value as ChartFilter['op'],
            value: value.value.trim(),
          })),
      };
    },
    setFields(columns: [string, string][]) {
      fields = columns;
      for (const { field } of rows)
        if (field instanceof HTMLSelectElement)
          setChartOptions(field, fields, field.value);
    },
    set(data?: ChartDataSettings) {
      rows.length = 0;
      rules.replaceChildren();
      match.value = data?.match ?? 'all';
      for (const filter of data?.filters ?? []) insert(filter);
      add.disabled = rows.length >= 20;
    },
  };
}

import { I18n } from '@affine/i18n';
import type { Store } from '@blocksuite/affine/store';

import {
  chartFieldGroup,
  createChartEditor,
} from '../../components/spreadsheet/chart-editor';
import { setChartOptions } from '../../components/spreadsheet/chart-filters-form';
import {
  chartAggregations,
  chartNumber,
  type ChartType,
  chartTypes,
  supportsChartSeries,
} from '../../components/spreadsheet/chart-model';
import { chartSettingsForm } from '../../components/spreadsheet/chart-settings-form';
import { sourceSelector } from '../../components/spreadsheet/chart-source-form';
import {
  chartSource,
  chartSources,
  type TableChartOptions,
  tableChartSnapshot,
} from './table-source';

export function openTableChartDialog(
  store: Store,
  save: (options: TableChartOptions) => void,
  initial?: TableChartOptions,
  initialType?: ChartType,
  sourceId?: string,
  section?: 'filters',
  changeMode?: (mode: 'own' | 'sheet') => void
) {
  const dialog = document.createElement('dialog');
  dialog.className = 'spreadsheet-chart-dialog';
  dialog.addEventListener('close', () => dialog.remove());
  const { heading, form, data, style, updatePreview } = createChartEditor(
    dialog,
    () => tableChartSnapshot(store, readOptions())
  );
  heading.textContent = initial
    ? I18n['com.affine.spreadsheet.chart.edit']()
    : I18n['com.affine.spreadsheet.chart.from-table']();

  function field(text: string, input: HTMLInputElement | HTMLSelectElement) {
    const label = document.createElement('label');
    const caption = document.createElement('span');
    caption.textContent = text;
    label.append(caption, input);
    data.append(label);
    return { caption, label };
  }
  function select(
    text: string,
    items: [string, string][] = [],
    value?: string
  ) {
    const input = document.createElement('select');
    setChartOptions(input, items, value);
    const fieldParts = field(text, input);
    return { input, ...fieldParts };
  }

  const title = document.createElement('input');
  title.maxLength = 120;
  title.value = initial?.title ?? '';
  title.placeholder = I18n['com.affine.spreadsheet.chart.title-example']();
  const titleField = field(I18n['com.affine.spreadsheet.chart.title'](), title);
  titleField.label.className = 'spreadsheet-chart-title-field';
  form.prepend(titleField.label);
  if (changeMode) {
    const mode = sourceSelector('table', true);
    field(I18n['com.affine.spreadsheet.chart.source'](), mode);
    mode.onchange = () => {
      const selected = mode.value;
      if (selected !== 'own' && selected !== 'sheet') return;
      dialog.close();
      changeMode(selected);
    };
  }
  const sources = chartSources(store);
  const { input: source, label: sourceLabel } = select(
    I18n['com.affine.spreadsheet.source'](),
    sources.map(({ id, label }) => [id, label]),
    initial?.sourceId ?? sourceId
  );
  const type = document.createElement('select');
  setChartOptions(
    type,
    Object.entries(chartTypes),
    initialType ?? initial?.type
  );
  const header = document.createElement('input');
  header.type = 'checkbox';
  header.checked = initial?.header ?? true;
  const headerField = field(
    I18n['com.affine.spreadsheet.chart.header'](),
    header
  );
  data.append(
    chartFieldGroup(
      I18n['com.affine.spreadsheet.chart.source'](),
      sourceLabel,
      headerField.label
    )
  );
  const categoryField = select(
    I18n['com.affine.spreadsheet.chart.categories']()
  );
  const { input: category } = categoryField;
  const measureField = select(I18n['com.affine.spreadsheet.chart.values']());
  const { input: measure } = measureField;
  const aggregationField = select(
    I18n['com.affine.spreadsheet.chart.aggregate'](),
    Object.entries(chartAggregations),
    initial?.aggregation
  );
  const { input: aggregation } = aggregationField;
  const seriesField = select(I18n['com.affine.spreadsheet.chart.group-by']());
  const { input: series } = seriesField;
  const x = chartFieldGroup(
    I18n['com.affine.spreadsheet.chart.x-axis'](),
    categoryField.label
  );
  const y = chartFieldGroup(
    I18n['com.affine.spreadsheet.chart.y-axis'](),
    measureField.label,
    aggregationField.label,
    seriesField.label
  );
  data.append(x, y);
  const settings = chartSettingsForm(type, aggregation, {
    preview: data =>
      tableChartSnapshot(store, { ...readOptions(), data }).points,
  });
  data.append(...settings.dataElements);
  style.append(...settings.styleElements);
  function readOptions(): TableChartOptions {
    return {
      sourceId: source.value,
      title: title.value.trim(),
      type: type.value as ChartType,
      category: category.value,
      measure: measure.value,
      series: series.value,
      aggregation: aggregation.value as TableChartOptions['aggregation'],
      header: header.checked,
      ...settings.read(),
    };
  }
  const status = document.createElement('p');
  status.setAttribute('role', 'status');
  status.className = 'spreadsheet-chart-status';
  const controls = document.createElement('div');
  controls.className = 'spreadsheet-chart-toolbar spreadsheet-chart-submit';
  const submit = document.createElement('button');
  submit.className = 'spreadsheet-action spreadsheet-primary-action';
  submit.textContent = initial
    ? I18n['Save']()
    : I18n['com.affine.spreadsheet.insert']();
  const cancel = document.createElement('button');
  cancel.type = 'button';
  cancel.className = 'spreadsheet-action';
  cancel.textContent = sources.length
    ? I18n['Cancel']()
    : I18n['com.affine.spreadsheet.close']();
  cancel.onclick = () => dialog.close();
  controls.append(submit, cancel);
  form.append(status, controls);

  function showFields() {
    const scatter = type.value === 'scatter';
    const number = type.value === 'number';
    const circular = type.value === 'donut' || type.value === 'pie';
    categoryField.caption.textContent = scatter
      ? I18n['com.affine.spreadsheet.chart.x-values']()
      : I18n['com.affine.spreadsheet.chart.categories']();
    x.hidden = number;
    x.legend.textContent = circular
      ? I18n['com.affine.spreadsheet.chart.categories']()
      : I18n['com.affine.spreadsheet.chart.x-axis']();
    y.legend.textContent =
      number || circular
        ? I18n['com.affine.spreadsheet.chart.measure']()
        : I18n['com.affine.spreadsheet.chart.y-axis']();
    measureField.label.toggleAttribute(
      'hidden',
      !scatter && aggregation.value === 'count'
    );
    aggregationField.label.toggleAttribute('hidden', scatter);
    seriesField.label.toggleAttribute(
      'hidden',
      !supportsChartSeries(type.value as ChartType)
    );
    settings.update();
  }

  function setColumns(
    previousCategory?: string,
    previousMeasure?: string,
    previousSeries?: string
  ) {
    const data = chartSource(store, source.value, header.checked);
    headerField.label.toggleAttribute('hidden', !data?.table);
    const columns = data?.columns ?? [];
    const numeric =
      data &&
      columns.find(col =>
        data.rows.some(row => chartNumber(data.read(row, col.id)) !== undefined)
      );
    const entries = columns.map(({ id, label }): [string, string] => [
      id,
      label,
    ]);
    setChartOptions(
      category,
      [['', I18n['com.affine.spreadsheet.chart.per-row']()], ...entries],
      previousCategory ?? columns.find(col => col.id !== numeric?.id)?.id
    );
    setChartOptions(measure, entries, previousMeasure ?? numeric?.id);
    settings.setFields(entries);
    setChartOptions(
      series,
      [['', I18n['com.affine.spreadsheet.chart.no-series']()], ...entries],
      previousSeries
    );
    if (!initial && !numeric) aggregation.value = 'count';
    showFields();
  }

  source.onchange = () => setColumns();
  header.onchange = () =>
    setColumns(category.value, measure.value, series.value);
  category.onchange = measure.onchange = series.onchange = settings.update;
  type.onchange = aggregation.onchange = showFields;
  setColumns(initial?.category, initial?.measure, initial?.series);
  settings.set({
    data: initial?.data ?? { sort: initial?.sort },
    style: initial?.style,
  });
  submit.disabled = !sources.length;
  if (!sources.length)
    status.textContent = I18n['com.affine.spreadsheet.chart.needs-table']();
  form.onsubmit = event => {
    event.preventDefault();
    const current = chartSource(store, source.value, header.checked);
    if (store.readonly || !current) {
      status.textContent =
        I18n['com.affine.spreadsheet.chart.missing-source']();
      return;
    }
    // Resolve the IDs again in case a collaborator changed the table while
    // this dialog was open. A title edit should never change the data source.
    const options = readOptions();
    const columns = new Set(current.columns.map(column => column.id));
    const selected = [
      options.category,
      options.measure,
      options.series,
      ...(options.data?.filters ?? []).map(filter => filter.field),
    ];
    if (selected.some(id => id && !columns.has(id))) {
      status.textContent =
        I18n['com.affine.spreadsheet.chart.source-changed']();
      return;
    }
    try {
      save(options);
      dialog.close();
    } catch {
      status.textContent = I18n['com.affine.spreadsheet.chart.save-error']();
    }
  };
  document.body.append(dialog);
  dialog.showModal();
  updatePreview();
  if (section === 'filters') settings.showFilters();
  else (sources.length ? title : cancel).focus();
}

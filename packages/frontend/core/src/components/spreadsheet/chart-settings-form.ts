import { I18n } from '@affine/i18n';

import { chartTypePicker } from './chart-editor';
import { chartFiltersForm } from './chart-filters-form';
import {
  chartNumber,
  type ChartPoint,
  type ChartType,
  supportsChartSeries,
} from './chart-model';
import {
  type ChartDataSettings,
  chartSorts,
  type ChartStyle,
} from './chart-settings';

export function chartSettingsForm(
  type: HTMLSelectElement,
  aggregation: HTMLSelectElement,
  configuration: {
    sheet?: boolean;
    isOwn?: () => boolean;
    preview: (data: ChartDataSettings) => ChartPoint[];
  }
) {
  function section(title: string) {
    const node = document.createElement('details');
    node.className = 'spreadsheet-chart-section';
    const summary = document.createElement('summary');
    summary.textContent = title;
    const fields = document.createElement('div');
    fields.className = 'spreadsheet-chart-fields';
    node.append(summary, fields);
    return { node, fields };
  }
  function field<T extends HTMLInputElement | HTMLSelectElement>(
    parent: HTMLElement,
    title: string,
    input: T
  ) {
    const label = document.createElement('label');
    label.append(title, input);
    parent.append(label);
    return input;
  }
  function select(
    parent: HTMLElement,
    title: string,
    items: Record<string, string>
  ) {
    const input = document.createElement('select');
    for (const [value, text] of Object.entries(items)) {
      const option = document.createElement('option');
      option.value = value;
      option.textContent = text;
      input.append(option);
    }
    return field(parent, title, input);
  }
  function check(parent: HTMLElement, title: string) {
    const input = document.createElement('input');
    input.type = 'checkbox';
    return field(parent, title, input);
  }
  function axisName(parent: HTMLElement, title: string) {
    const input = document.createElement('input');
    input.maxLength = 60;
    return field(parent, title, input);
  }

  const filters = chartFiltersForm(Boolean(configuration.sheet), updateGroups);
  const data = section(I18n['com.affine.spreadsheet.chart.grouping']());
  const sort = select(
    data.fields,
    I18n['com.affine.spreadsheet.chart.sort'](),
    chartSorts
  );
  const period = select(
    data.fields,
    I18n['com.affine.spreadsheet.chart.group-dates'](),
    {
      none: I18n['com.affine.spreadsheet.none'](),
      day: I18n['com.affine.spreadsheet.chart.day'](),
      month: I18n['com.affine.spreadsheet.chart.month'](),
      year: I18n['com.affine.spreadsheet.chart.year'](),
    }
  );
  const groupLabels = configuration.sheet
    ? check(data.fields, I18n['com.affine.spreadsheet.chart.group-labels']())
    : undefined;
  const omitZero = check(
    data.fields,
    I18n['com.affine.spreadsheet.chart.omit-zero']()
  );
  const cumulative = check(
    data.fields,
    I18n['com.affine.spreadsheet.chart.running-total']()
  );
  const groups = document.createElement('div');
  groups.className = 'spreadsheet-chart-groups';
  data.fields.append(groups);

  const picker = chartTypePicker(type);
  const style = section(I18n['com.affine.spreadsheet.chart.appearance']());
  style.node.open = true;
  const palette = select(
    style.fields,
    I18n['com.affine.spreadsheet.chart.palette'](),
    {
      colorful: I18n['com.affine.spreadsheet.chart.palette.colorful'](),
      blue: I18n['com.affine.spreadsheet.chart.palette.blue'](),
      green: I18n['com.affine.spreadsheet.chart.palette.green'](),
      purple: I18n['com.affine.spreadsheet.chart.palette.purple'](),
      orange: I18n['com.affine.spreadsheet.chart.palette.orange'](),
    }
  );
  const height = select(
    style.fields,
    I18n['com.affine.spreadsheet.chart.height'](),
    {
      small: I18n['com.affine.spreadsheet.chart.height.small'](),
      medium: I18n['com.affine.spreadsheet.chart.height.medium'](),
      large: I18n['com.affine.spreadsheet.chart.height.large'](),
      extraLarge: I18n['com.affine.spreadsheet.chart.height.extra-large'](),
    }
  );
  const grid = select(
    style.fields,
    I18n['com.affine.spreadsheet.chart.grid'](),
    {
      horizontal: I18n['com.affine.spreadsheet.chart.grid.horizontal'](),
      vertical: I18n['com.affine.spreadsheet.chart.grid.vertical'](),
      both: I18n['com.affine.spreadsheet.chart.grid.both'](),
      none: I18n['com.affine.spreadsheet.none'](),
    }
  );
  const stacking = select(
    style.fields,
    I18n['com.affine.spreadsheet.chart.bars'](),
    {
      grouped: I18n['com.affine.spreadsheet.chart.bars.grouped'](),
      stacked: I18n['com.affine.spreadsheet.chart.bars.stacked'](),
      percent: I18n['com.affine.spreadsheet.chart.bars.percent'](),
    }
  );
  const labels = select(
    style.fields,
    I18n['com.affine.spreadsheet.chart.data-labels'](),
    {
      none: I18n['com.affine.spreadsheet.chart.labels.none'](),
      value: I18n['com.affine.spreadsheet.chart.value'](),
      category: I18n['com.affine.spreadsheet.chart.category'](),
      percent: I18n['com.affine.spreadsheet.chart.percent'](),
    }
  );
  const legend = check(
    style.fields,
    I18n['com.affine.spreadsheet.chart.legend']()
  );
  const center = check(
    style.fields,
    I18n['com.affine.spreadsheet.chart.center']()
  );
  const smooth = check(
    style.fields,
    I18n['com.affine.spreadsheet.chart.smooth']()
  );
  const gradient = check(
    style.fields,
    I18n['com.affine.spreadsheet.chart.gradient']()
  );
  const colorByValue = check(
    style.fields,
    I18n['com.affine.spreadsheet.chart.intensity']()
  );
  const xName = axisName(
    style.fields,
    I18n['com.affine.spreadsheet.chart.x-title']()
  );
  const yName = axisName(
    style.fields,
    I18n['com.affine.spreadsheet.chart.y-title']()
  );
  const scale = section(I18n['com.affine.spreadsheet.chart.scale']());
  function numberField(title: string, placeholder: string) {
    const input = document.createElement('input');
    input.inputMode = 'decimal';
    input.placeholder = placeholder;
    return field(scale.fields, title, input);
  }
  const min = numberField(
    I18n['com.affine.spreadsheet.chart.minimum'](),
    I18n['com.affine.spreadsheet.chart.auto']()
  );
  const max = numberField(
    I18n['com.affine.spreadsheet.chart.maximum'](),
    I18n['com.affine.spreadsheet.chart.auto']()
  );
  const reference = numberField(
    I18n['com.affine.spreadsheet.chart.reference-value'](),
    I18n['com.affine.spreadsheet.optional']()
  );
  const referenceName = axisName(
    scale.fields,
    I18n['com.affine.spreadsheet.chart.reference-name']()
  );
  function validateScale() {
    const lower = chartNumber(min.value);
    const upper = chartNumber(max.value);
    for (const input of [min, max, reference]) {
      input.setCustomValidity(
        !input.parentElement?.hidden &&
          !scale.node.hidden &&
          input.value.trim() &&
          chartNumber(input.value) === undefined
          ? I18n['com.affine.spreadsheet.chart.invalid-number']()
          : ''
      );
    }
    if (
      !scale.node.hidden &&
      lower !== undefined &&
      upper !== undefined &&
      lower >= upper
    )
      max.setCustomValidity(
        I18n['com.affine.spreadsheet.chart.invalid-bounds']()
      );
  }
  min.oninput = max.oninput = reference.oninput = validateScale;
  const hidden = new Set<string>();
  const hiddenSeries = new Set<string>();

  function readData(): ChartDataSettings {
    return {
      sort: sort.value as ChartDataSettings['sort'],
      period:
        period.value === 'none'
          ? undefined
          : (period.value as ChartDataSettings['period']),
      cumulative: !cumulative.disabled && cumulative.checked,
      groupLabels: groupLabels?.checked,
      omitZero: omitZero.checked,
      hidden: [...hidden],
      hiddenSeries: [...hiddenSeries],
      ...filters.read(),
    };
  }

  function updateGroups() {
    if (!data.node.open) return;
    const dataSettings = readData();
    const points = configuration.preview({
      ...dataSettings,
      hidden: [],
      hiddenSeries: [],
      cumulative: false,
    });
    groups.replaceChildren();
    if (type.value === 'number' || type.value === 'scatter') return;
    for (const [title, names, selection] of [
      [
        I18n['com.affine.spreadsheet.chart.visible-categories'](),
        [...new Set(points.map(point => point.label))],
        hidden,
      ],
      [
        I18n['com.affine.spreadsheet.chart.visible-series'](),
        [
          ...new Set(
            points.flatMap(point =>
              point.series === undefined ? [] : [point.series]
            )
          ),
        ],
        hiddenSeries,
      ],
    ] as const) {
      if (!names.length) continue;
      const fieldset = document.createElement('fieldset');
      const caption = document.createElement('legend');
      caption.textContent = title;
      fieldset.append(caption);
      for (const name of names) {
        const input = check(fieldset, name);
        input.checked = !selection.has(name);
        input.onchange = () => {
          if (input.checked) selection.delete(name);
          else selection.add(name);
        };
      }
      groups.append(fieldset);
    }
  }

  function update() {
    picker.update();
    const kind = type.value as ChartType;
    const circular = kind === 'donut' || kind === 'pie';
    const bars = kind === 'bar' || kind === 'horizontalBar';
    const line = kind === 'line' || kind === 'area';
    const scatter = kind === 'scatter';
    const number = kind === 'number';
    const axes = !circular && !number;
    const show = (input: HTMLElement, visible: boolean) =>
      input.parentElement?.toggleAttribute('hidden', !visible);
    const own = Boolean(configuration.isOwn?.());
    data.node.hidden = number || scatter || own;
    filters.details.hidden = own;
    scale.node.hidden = !axes;
    validateScale();
    show(stacking, bars);
    show(smooth, line);
    show(gradient, line);
    show(center, kind === 'donut');
    show(colorByValue, (bars || circular) && palette.value !== 'colorful');
    show(legend, circular || scatter || supportsChartSeries(kind));
    show(labels, !number);
    const percent = labels.querySelector('option[value="percent"]');
    if (percent instanceof HTMLOptionElement) percent.disabled = !circular;
    if (!circular && labels.value === 'percent') labels.value = 'value';
    for (const input of [grid, xName, yName]) show(input, axes);
    cumulative.disabled =
      !(bars || line) || !['sum', 'count'].includes(aggregation.value);
    show(cumulative, !cumulative.disabled);
    updateGroups();
  }
  palette.onchange = update;
  period.onchange = omitZero.onchange = updateGroups;
  if (groupLabels) groupLabels.onchange = updateGroups;
  data.node.ontoggle = updateGroups;

  return {
    dataElements: [data.node, filters.details, scale.node],
    styleElements: [picker.group, style.node],
    setFields: filters.setFields,
    showFilters() {
      filters.details.open = true;
      filters.details.querySelector('summary')?.focus();
    },
    update,
    read() {
      const style: ChartStyle = {
        palette: palette.value as ChartStyle['palette'],
        height: height.value as ChartStyle['height'],
        grid: grid.value as ChartStyle['grid'],
        stacking: stacking.value as ChartStyle['stacking'],
        labels: labels.value as ChartStyle['labels'],
        legend: legend.checked,
        center: center.checked,
        smooth: smooth.checked,
        gradient: gradient.checked,
        colorByValue: colorByValue.checked,
        xName: xName.value.trim(),
        yName: yName.value.trim(),
        min: scale.node.hidden ? undefined : chartNumber(min.value),
        max: scale.node.hidden ? undefined : chartNumber(max.value),
        reference: scale.node.hidden ? undefined : chartNumber(reference.value),
        referenceName: referenceName.value.trim(),
      };
      return { data: readData(), style };
    },
    set(values: { data?: ChartDataSettings; style?: ChartStyle }) {
      filters.details.open = false;
      filters.set(values.data);
      sort.value = values.data?.sort ?? 'source';
      period.value = values.data?.period ?? 'none';
      if (groupLabels) groupLabels.checked = values.data?.groupLabels ?? false;
      omitZero.checked = values.data?.omitZero ?? false;
      cumulative.checked = values.data?.cumulative ?? false;
      hidden.clear();
      hiddenSeries.clear();
      for (const name of values.data?.hidden ?? []) hidden.add(name);
      for (const name of values.data?.hiddenSeries ?? [])
        hiddenSeries.add(name);
      palette.value = values.style?.palette ?? 'colorful';
      height.value = values.style?.height ?? 'medium';
      grid.value =
        values.style?.grid ??
        (type.value === 'horizontalBar'
          ? 'vertical'
          : type.value === 'scatter'
            ? 'both'
            : 'horizontal');
      stacking.value = values.style?.stacking ?? 'grouped';
      labels.value = values.style?.labels ?? 'none';
      legend.checked = values.style?.legend ?? true;
      center.checked = values.style?.center ?? false;
      smooth.checked = values.style?.smooth ?? false;
      gradient.checked = values.style?.gradient ?? false;
      colorByValue.checked = values.style?.colorByValue ?? false;
      xName.value = values.style?.xName ?? '';
      yName.value = values.style?.yName ?? '';
      min.value = String(values.style?.min ?? '');
      max.value = String(values.style?.max ?? '');
      reference.value = String(values.style?.reference ?? '');
      referenceName.value = values.style?.referenceName ?? '';
      update();
    },
  };
}

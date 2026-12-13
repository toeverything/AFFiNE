import { I18n } from '@affine/i18n';
import { nanoid } from 'nanoid';

import {
  type ChartDataSettings,
  chartObject,
  type ChartStyle,
  passesChartFilters,
  readChartDataSettings,
  readChartStyle,
} from './chart-settings';
import { address, calculateSheet, coordinates, type SheetMap } from './model';

export const chartPrefix = 'chart:';
export const chartPointLimit = 200;
export const chartSeriesLimit = 50;
export const chartFileLimit = 2_500_000;
export const chartRangeLength = 24;
export const chartTypes = {
  get bar() {
    return I18n['com.affine.spreadsheet.chart.type.column']();
  },
  get horizontalBar() {
    return I18n['com.affine.spreadsheet.chart.type.bar']();
  },
  get line() {
    return I18n['com.affine.spreadsheet.chart.type.line']();
  },
  get area() {
    return I18n['com.affine.spreadsheet.chart.type.area']();
  },
  get pie() {
    return I18n['com.affine.spreadsheet.chart.type.pie']();
  },
  get donut() {
    return I18n['com.affine.spreadsheet.chart.type.doughnut']();
  },
  get scatter() {
    return I18n['com.affine.spreadsheet.chart.type.scatter']();
  },
  get number() {
    return I18n['com.affine.spreadsheet.chart.type.number']();
  },
};

export type ChartType = keyof typeof chartTypes;

export const chartAggregations = {
  get sum() {
    return I18n['com.affine.spreadsheet.chart.aggregation.sum']();
  },
  get count() {
    return I18n['com.affine.spreadsheet.chart.aggregation.count']();
  },
  get average() {
    return I18n['com.affine.spreadsheet.chart.aggregation.average']();
  },
  get min() {
    return I18n['com.affine.spreadsheet.chart.aggregation.minimum']();
  },
  get max() {
    return I18n['com.affine.spreadsheet.chart.aggregation.maximum']();
  },
};

export type ChartAggregation = keyof typeof chartAggregations;

export type ChartRangeSeries = {
  name: string;
  y: string;
  x?: string;
};

export type ChartOptions = {
  title: string;
  type: ChartType;
  labels: string;
  values: string;
  aggregation?: ChartAggregation;
  series?: string;
  rangeSeries?: ChartRangeSeries[];
  data?: ChartDataSettings;
  style?: ChartStyle;
};

export type ChartPoint = {
  label: string;
  value: number;
  x?: number;
  series?: string;
};
export type ChartSample = {
  ref: string;
  name?: string;
  label: string;
  value?: number;
  series?: string;
  x?: number;
};

export type ChartSnapshot = {
  title: string;
  type: ChartType;
  points: ChartPoint[];
  style?: ChartStyle;
  sources?: Map<ChartPoint, ChartSample[]>;
};

export type SheetChart =
  | { kind: 'range'; options: ChartOptions }
  | { kind: 'snapshot'; snapshot: ChartSnapshot };

function isChartType(value: unknown): value is ChartType {
  return typeof value === 'string' && Object.hasOwn(chartTypes, value);
}

export function isChartAggregation(value: unknown): value is ChartAggregation {
  return typeof value === 'string' && Object.hasOwn(chartAggregations, value);
}

export function chartNumber(value: unknown) {
  if (typeof value === 'number')
    return Number.isFinite(value) ? value : undefined;
  if (typeof value !== 'string' || !value.trim()) return undefined;
  const numeric = Number(value.trim().replace(',', '.'));
  return Number.isFinite(numeric) ? numeric : undefined;
}

export function aggregateChart(
  values: number[],
  aggregation: ChartAggregation
) {
  if (aggregation === 'count') return values.length;
  if (!values.length) return undefined;
  if (aggregation === 'min')
    return values.reduce((min, value) => Math.min(min, value));
  if (aggregation === 'max')
    return values.reduce((max, value) => Math.max(max, value));
  const total = values.reduce((sum, value) => sum + value, 0);
  return aggregation === 'average' ? total / values.length : total;
}

function decode(source: string) {
  if (source.length > chartFileLimit) return undefined;
  try {
    const data: unknown = JSON.parse(source);
    return chartObject(data) ? data : undefined;
  } catch {
    return undefined;
  }
}

function readSnapshot(data: unknown): ChartSnapshot | undefined {
  if (
    !chartObject(data) ||
    typeof data.title !== 'string' ||
    data.title.length > 120 ||
    !isChartType(data.type) ||
    !Array.isArray(data.points) ||
    data.points.length > chartPointLimit * chartSeriesLimit
  )
    return undefined;
  const points: ChartSnapshot['points'] = [];
  for (const point of data.points) {
    if (
      !chartObject(point) ||
      typeof point.label !== 'string' ||
      point.label.length > 100 ||
      typeof point.value !== 'number' ||
      !Number.isFinite(point.value) ||
      (point.series !== undefined &&
        (typeof point.series !== 'string' || point.series.length > 100)) ||
      (point.x !== undefined &&
        (typeof point.x !== 'number' || !Number.isFinite(point.x)))
    )
      return undefined;
    const { label, value, x, series } = point;
    points.push({
      label,
      value,
      ...(x !== undefined && { x }),
      ...(series !== undefined && { series }),
    });
  }
  const style = readChartStyle(data.style);
  return {
    title: data.title,
    type: data.type,
    points,
    ...(style && { style }),
  };
}

export function parseChartFile(source: string) {
  const data = decode(source);
  return data?.format === 'affine-spreadsheet-chart-v1'
    ? readSnapshot(data.chart)
    : undefined;
}

export function chartFile(snapshot: ChartSnapshot) {
  return JSON.stringify({
    format: 'affine-spreadsheet-chart-v1',
    chart: {
      title: snapshot.title,
      type: snapshot.type,
      style: snapshot.style,
      points: snapshot.points,
    },
  });
}

export function chartRange(source: string): string[] {
  const match =
    /^([a-z]{1,3}[1-9]\d{0,6})(?:\s*:\s*([a-z]{1,3}[1-9]\d{0,6}))?$/i.exec(
      source.trim()
    );
  if (!match) return [];
  const first = coordinates(match[1].toUpperCase());
  const last = coordinates((match[2] ?? match[1]).toUpperCase());
  if (!first || !last) return [];
  if (first.column !== last.column && first.row !== last.row) return [];
  const count =
    Math.max(
      Math.abs(first.row - last.row),
      Math.abs(first.column - last.column)
    ) + 1;
  if (count > chartPointLimit) return [];
  const row = Math.min(first.row, last.row);
  const column = Math.min(first.column, last.column);
  if (first.column === last.column)
    return Array.from({ length: count }, (_, index) =>
      address(row + index, column)
    );
  return Array.from({ length: count }, (_, index) =>
    address(row, column + index)
  );
}

// Validate both the single-range editor and named series. Each series
// may have its own X axis for scatter plots.
export function validChartRanges(options: ChartOptions) {
  const { labels, values, series, rangeSeries, type, data } = options;
  const sharedX = chartRange(labels).length;
  if (labels && !sharedX) return false;
  const count = chartRange(values).length;
  if (!count || (series && chartRange(series).length !== count)) return false;
  if (data?.filters?.some(filter => !chartRange(filter.field).length))
    return false;
  if (!rangeSeries?.length) return !labels || sharedX === count;
  return rangeSeries.every(({ x, y }) => {
    const length = chartRange(y).length;
    if (!length) return false;
    if (type === 'scatter' && x) return chartRange(x).length === length;
    return !labels || sharedX === length;
  });
}

export function createSheetChart(map: SheetMap, type: ChartType = 'bar') {
  const key = chartPrefix + nanoid();
  const options = suggestChartOptions(map) ?? {
    title: '',
    labels: 'A2:A6',
    values: 'B2:B6',
  };
  map.set(
    key,
    JSON.stringify({
      kind: 'range',
      options: { ...options, type },
    } satisfies SheetChart)
  );
  return key;
}

export function suggestChartOptions(map: SheetMap): ChartOptions | undefined {
  const calculate = calculateSheet(map);
  const numeric = new Map<
    number,
    { first: number; last: number; count: number }
  >();
  const textColumns = new Set<number>();
  for (const key of map.keys()) {
    const position = coordinates(key);
    if (!position) continue;
    const { row, column } = position;
    const value = calculate(key);
    if (chartNumber(value) === undefined) {
      if (value && !value.startsWith('#')) textColumns.add(column);
      continue;
    }
    const range = numeric.get(column);
    if (range) {
      range.first = Math.min(row, range.first);
      range.last = Math.max(row, range.last);
      range.count++;
    } else numeric.set(column, { first: row, last: row, count: 1 });
  }
  const found = [...numeric].sort(
    ([a, first], [b, second]) => second.count - first.count || a - b
  )[0];
  if (!found) return undefined;
  const [column, { first, last }] = found;
  const end = Math.min(last, first + chartPointLimit - 1);
  const range = (col: number) =>
    first === end
      ? address(first, col)
      : `${address(first, col)}:${address(end, col)}`;
  const title = first > 0 ? calculate(address(first - 1, column)) : '';
  return {
    title:
      title && chartNumber(title) === undefined && !title.startsWith('#')
        ? title.slice(0, 120)
        : '',
    type: 'bar',
    labels: textColumns.has(column - 1) ? range(column - 1) : '',
    values: range(column),
  };
}

export function chartsIn(map: SheetMap) {
  const charts: { key: string; chart: SheetChart }[] = [];
  map.forEach((value, key) => {
    if (!key.startsWith(chartPrefix)) return;
    const data = decode(value);
    if (!data) return;
    if (data.kind === 'snapshot') {
      const snapshot = readSnapshot(data.snapshot);
      if (snapshot) charts.push({ key, chart: { kind: 'snapshot', snapshot } });
    } else if (data.kind === 'range' && chartObject(data.options)) {
      const {
        title,
        type,
        labels,
        values,
        aggregation,
        series,
        rangeSeries,
        style,
        data: settings,
      } = data.options;
      if (
        typeof title === 'string' &&
        title.length <= 120 &&
        isChartType(type) &&
        typeof labels === 'string' &&
        labels.length <= chartRangeLength &&
        typeof values === 'string' &&
        values.length <= chartRangeLength
      ) {
        charts.push({
          key,
          chart: {
            kind: 'range',
            options: {
              title,
              type,
              labels,
              values,
              ...(isChartAggregation(aggregation) && { aggregation }),
              ...(typeof series === 'string' &&
                series.length <= chartRangeLength && { series }),
              ...(Array.isArray(rangeSeries) && {
                rangeSeries: rangeSeries
                  .slice(0, chartSeriesLimit)
                  .flatMap((series): ChartRangeSeries[] => {
                    if (
                      !chartObject(series) ||
                      typeof series.name !== 'string' ||
                      typeof series.y !== 'string' ||
                      series.y.length > chartRangeLength
                    )
                      return [];
                    return [
                      {
                        name: series.name.slice(0, 100),
                        y: series.y,
                        ...(typeof series.x === 'string' &&
                          series.x.length <= chartRangeLength && {
                            x: series.x,
                          }),
                      },
                    ];
                  }),
              }),
              ...(chartObject(style) && { style: readChartStyle(style) }),
              ...(chartObject(settings) && {
                data: readChartDataSettings(settings),
              }),
            },
          },
        });
      }
    }
  });
  return charts;
}

const chartCollator = new Intl.Collator(undefined, { numeric: true });

export function chartDateLabel(
  label: string,
  period: ChartDataSettings['period']
) {
  if (!period || !/^\d{4}-\d{2}-\d{2}(?:$|T)/.test(label)) return label;
  return label.slice(0, { year: 4, month: 7, day: 10 }[period]);
}

export function chartFromSamples(
  options: {
    title: string;
    type: ChartType;
    style?: ChartStyle;
    data?: ChartDataSettings;
  },
  samples: ChartSample[],
  aggregation: ChartAggregation,
  group: boolean,
  domain?: { categories: string[]; series: string[] }
): ChartSnapshot {
  const { title, type, style, data } = options;
  const sources = new Map<ChartPoint, ChartSample[]>();
  const hidden = new Set(data?.hidden);
  const hiddenSeries = new Set(data?.hiddenSeries);
  const number = type === 'number';
  const scatter = type === 'scatter';
  const buckets = new Map<string, Map<string | undefined, ChartSample[]>>();
  for (const [index, sample] of samples.entries()) {
    if (sample.value === undefined && (scatter || aggregation !== 'count'))
      continue;
    if (scatter && sample.x === undefined) continue;
    const label = chartDateLabel(sample.label, data?.period).slice(0, 100);
    const series = sample.series?.slice(0, 100);
    if (
      !number &&
      !scatter &&
      (hidden.has(label) || (series !== undefined && hiddenSeries.has(series)))
    )
      continue;
    const groupKey = number ? '' : group && !scatter ? label : String(index);
    let bucket = buckets.get(groupKey);
    if (!bucket) buckets.set(groupKey, (bucket = new Map()));
    const key = number ? undefined : series;
    const rows = bucket.get(key);
    if (rows) rows.push(sample);
    else bucket.set(key, [sample]);
  }
  if (
    domain &&
    !number &&
    !scatter &&
    data?.omitZero === false &&
    (aggregation === 'count' || aggregation === 'sum')
  ) {
    for (const raw of domain.categories.slice(0, chartPointLimit)) {
      const label = raw.slice(0, 100);
      if (!hidden.has(label) && !buckets.has(label))
        buckets.set(label, new Map());
    }
    const knownSeries = domain.series
      .slice(0, chartSeriesLimit)
      .map(name => name.slice(0, 100));
    for (const bucket of buckets.values()) {
      const series = knownSeries.length
        ? knownSeries
        : bucket.size
          ? []
          : [undefined];
      for (const name of series) {
        if (
          (name === undefined || !hiddenSeries.has(name)) &&
          !bucket.has(name)
        )
          bucket.set(name, []);
      }
    }
  }
  if (number && aggregation === 'count' && !buckets.size)
    buckets.set('', new Map([[undefined, []]]));
  const groups = [...buckets]
    .map(([groupKey, bucket]) => {
      const group: ChartPoint[] = [];
      for (const [series, rows] of bucket) {
        const value = rows.length
          ? aggregateChart(
              rows.map(row => row.value ?? 1),
              scatter ? 'sum' : aggregation
            )
          : 0;
        if (
          value === undefined ||
          !Number.isFinite(value) ||
          (data?.omitZero && value === 0 && !number)
        )
          continue;
        const label = number
          ? chartAggregations[aggregation]
          : rows[0]
            ? chartDateLabel(rows[0].label, data?.period).slice(0, 100)
            : groupKey;
        const point = {
          label,
          value,
          ...(series !== undefined && { series }),
          ...(scatter && { x: rows[0].x }),
        };
        sources.set(point, rows);
        group.push(point);
      }
      return group;
    })
    .filter(group => group.length);
  if (!number && !scatter) {
    const totals = (group: ChartPoint[]) =>
      group.reduce((sum, point) => sum + point.value, 0);
    switch (data?.sort) {
      case 'labelAscending':
        groups.sort((a, b) => chartCollator.compare(a[0].label, b[0].label));
        break;
      case 'labelDescending':
        groups.sort((a, b) => chartCollator.compare(b[0].label, a[0].label));
        break;
      case 'ascending':
        groups.sort((a, b) => totals(a) - totals(b));
        break;
      case 'descending':
        groups.sort((a, b) => totals(b) - totals(a));
        break;
    }
  }
  const points: ChartPoint[] = [];
  const visibleSeries = new Set<string>();
  const running = new Map<
    string | undefined,
    { value: number; rows: ChartSample[] }
  >();
  const cumulative =
    !number &&
    !scatter &&
    data?.cumulative &&
    (aggregation === 'sum' || aggregation === 'count');
  for (const group of groups.slice(0, chartPointLimit)) {
    for (const point of group) {
      if (point.series !== undefined) {
        if (
          visibleSeries.size === chartSeriesLimit &&
          !visibleSeries.has(point.series)
        )
          continue;
        visibleSeries.add(point.series);
      }
      if (cumulative) {
        const previous = running.get(point.series);
        const rows = sources.get(point) ?? [];
        const total = (previous?.value ?? 0) + point.value;
        const history = previous ? previous.rows.concat(rows) : rows;
        running.set(point.series, {
          value: Number.isFinite(total) ? total : point.value,
          rows: history,
        });
        if (Number.isFinite(total)) point.value = total;
        sources.set(point, history);
      }
      points.push(point);
    }
  }
  return { title, type, points, ...(style && { style }), sources };
}

export function supportsChartSeries(type: ChartType) {
  return (
    type === 'bar' ||
    type === 'horizontalBar' ||
    type === 'line' ||
    type === 'area'
  );
}

export function chartSnapshot(
  chart: SheetChart,
  calculate: (address: string) => string
): ChartSnapshot {
  if (chart.kind === 'snapshot') return chart.snapshot;
  const {
    type,
    labels,
    values,
    series,
    rangeSeries,
    data,
    aggregation = 'sum',
  } = chart.options;
  const labelRange = chartRange(labels);
  const seriesRange =
    supportsChartSeries(type) && series ? chartRange(series) : [];
  const filterRanges = new Map(
    data?.filters?.map(filter => [filter.field, chartRange(filter.field)])
  );
  const named = rangeSeries?.length ? rangeSeries : undefined;
  const acceptsSeries = type === 'scatter' || supportsChartSeries(type);
  const ranges = named ?? [{ name: '', y: values }];
  const samples = ranges.flatMap((source, seriesIndex) => {
    const xRange =
      type === 'scatter' && source.x ? chartRange(source.x) : labelRange;
    return chartRange(source.y).flatMap((cell, index): ChartSample[] => {
      if (
        !passesChartFilters(data, field => {
          const address = filterRanges.get(field)?.[index];
          return address ? calculate(address) : '';
        })
      )
        return [];

      const raw = calculate(cell);
      const value = chartNumber(raw);
      const category = xRange[index] && calculate(xRange[index]).trim();
      if (
        value === undefined &&
        !(aggregation === 'count' && type !== 'number' && (raw || category))
      )
        return [];
      return [
        {
          ref: cell,
          label:
            type === 'scatter'
              ? cell
              : category || (named ? String(index + 1) : cell),
          value,
          ...(named && acceptsSeries
            ? {
                series:
                  source.name ||
                  I18n['com.affine.spreadsheet.chart.numbered-series']({
                    index: String(seriesIndex + 1),
                  }),
              }
            : !named &&
              seriesRange.length && {
                series:
                  (seriesRange[index] &&
                    calculate(seriesRange[index]).trim()) ||
                  I18n['com.affine.spreadsheet.blank'](),
              }),
          ...(type === 'scatter' && {
            x: xRange.length ? chartNumber(category) : index + 1,
          }),
        },
      ];
    });
  });
  return chartFromSamples(
    chart.options,
    samples,
    aggregation,
    Boolean(named || seriesRange.length || data?.groupLabels || data?.period)
  );
}

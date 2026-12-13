import { I18n } from '@affine/i18n';

import { setSheetCell, sheetCheckboxState } from './cell-checkbox';
import {
  type ChartOptions,
  chartPointLimit,
  chartRange,
  type SheetChart,
  validChartRanges,
} from './chart-model';
import type { ChartDataView } from './chart-view';
import {
  address,
  coordinates,
  sheetColumns,
  type SheetMap,
  sheetRows,
} from './model';

function extend(source: string) {
  const range = chartRange(source);
  if (!range.length || range.length >= chartPointLimit) return source;
  const first = coordinates(range[0]);
  const last = coordinates(range[range.length - 1]);
  if (!first || !last) return source;
  const horizontal = first.row === last.row && first.column !== last.column;
  const row = last.row + (horizontal ? 0 : 1);
  const column = last.column + (horizontal ? 1 : 0);
  if (row >= sheetRows || column >= sheetColumns) return source;
  return `${range[0]}:${address(row, column)}`;
}

// A new row must extend the values and their matching labels together.
// Named series can point in different directions, so they require explicit edits.
function appendChartRow(options: ChartOptions): ChartOptions | undefined {
  if (options.rangeSeries?.length) return;
  const values = extend(options.values);
  if (values === options.values) return;
  const length = chartRange(options.values).length;
  const next = {
    ...options,
    values,
    labels: extend(options.labels),
    series: options.series && extend(options.series),
    data: options.data && {
      ...options.data,
      filters: options.data.filters?.map(filter =>
        chartRange(filter.field).length === length
          ? { ...filter, field: extend(filter.field) }
          : filter
      ),
    },
  };
  return validChartRanges(next) ? next : undefined;
}

export function sheetChartData(
  map: SheetMap,
  key: string | undefined,
  chart: SheetChart,
  readonly: boolean,
  canWrite = () => true
): ChartDataView {
  if (chart.kind === 'snapshot')
    return {
      columns: [
        I18n['com.affine.spreadsheet.chart.category'](),
        I18n['com.affine.spreadsheet.chart.value'](),
        I18n['com.affine.spreadsheet.chart.series'](),
      ],
      rows: chart.snapshot.points.map((point, index) => ({
        id: String(index),
        name: String(index + 1),
        cells: [point.label, String(point.value), point.series ?? ''].map(
          value => ({ value })
        ),
      })),
    };
  const { labels, values, series, type, rangeSeries } = chart.options;
  const fields: [string, string[]][] = [
    [
      type === 'scatter' ? 'X' : I18n['com.affine.spreadsheet.chart.label'](),
      chartRange(labels),
    ],
  ];
  if (rangeSeries?.length) {
    rangeSeries.forEach(({ name, x, y }, index) => {
      const label =
        name ||
        I18n['com.affine.spreadsheet.chart.numbered-series']({
          index: String(index + 1),
        });
      if (type === 'scatter' && x) fields.push([`X · ${label}`, chartRange(x)]);
      fields.push([`Y · ${label}`, chartRange(y)]);
    });
  } else {
    fields.push(
      [
        type === 'scatter' ? 'Y' : I18n['com.affine.spreadsheet.chart.value'](),
        chartRange(values),
      ],
      [I18n['com.affine.spreadsheet.chart.series'](), chartRange(series ?? '')]
    );
  }
  const active = fields.filter(([, range]) => range.length);
  const primary = rangeSeries?.length
    ? rangeSeries
        .map(({ y }) => chartRange(y))
        .reduce(
          (longest, range) => (range.length > longest.length ? range : longest),
          []
        )
    : chartRange(values);
  const rows = primary.map((cell, index) => ({
    id: cell,
    name: cell,
    cells: active.map(([, range]) => {
      const address = range[index];
      if (!address) return { value: '' };
      const checked = sheetCheckboxState(map, address);
      return {
        type: checked === undefined ? undefined : ('checkbox' as const),
        value:
          checked !== undefined && !readonly
            ? String(checked)
            : (map.get(address) ?? ''),
        write: readonly
          ? undefined
          : (value: string) => {
              if (!canWrite() || (key && !map.has(key))) return false;
              setSheetCell(map, address, value);
              return true;
            },
      };
    }),
  }));
  const previous = key && map.get(key);
  const next = !readonly && previous && appendChartRow(chart.options);
  return {
    columns: active.map(([name]) => name),
    rows,
    add:
      key && next
        ? () => {
            // A chart can be edited in another view while this tab is open.
            if (!canWrite() || map.get(key) !== previous) return;
            map.set(
              key,
              JSON.stringify({
                kind: 'range',
                options: next,
              } satisfies SheetChart)
            );
          }
        : undefined,
  };
}

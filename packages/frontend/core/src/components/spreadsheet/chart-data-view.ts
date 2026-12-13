import { setSheetCell, sheetCheckboxState } from './cell-checkbox';
import {
  chartPointLimit,
  chartRange,
  chartsIn,
  type SheetChart,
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

export function sheetChartData(
  map: SheetMap,
  key: string | undefined,
  chart: SheetChart,
  readonly: boolean,
  canWrite = () => true
): ChartDataView {
  if (chart.kind === 'snapshot')
    return {
      columns: ['Catégorie', 'Valeur', 'Série'],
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
    [type === 'scatter' ? 'X' : 'Libellé', chartRange(labels)],
  ];
  if (rangeSeries?.length) {
    rangeSeries.forEach(({ name, x, y }, index) => {
      const label = name || `Série ${index + 1}`;
      if (type === 'scatter' && x) fields.push([`X · ${label}`, chartRange(x)]);
      fields.push([`Y · ${label}`, chartRange(y)]);
    });
  } else {
    fields.push(
      [type === 'scatter' ? 'Y' : 'Valeur', chartRange(values)],
      ['Série', chartRange(series ?? '')]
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
  return {
    columns: active.map(([name]) => name),
    rows,
    add:
      readonly || !key || rangeSeries?.length || extend(values) === values
        ? undefined
        : () => {
            const current = chartsIn(map).find(
              chart => chart.key === key
            )?.chart;
            if (current?.kind !== 'range') return;
            const options = current.options;
            if (extend(options.values) === options.values) return;
            const length = chartRange(options.values).length;
            const extendAligned = (range: string) =>
              chartRange(range).length === length ? extend(range) : range;
            map.set(
              key,
              JSON.stringify({
                kind: 'range',
                options: {
                  ...options,
                  labels: extendAligned(options.labels),
                  values: extend(options.values),
                  series: options.series && extendAligned(options.series),
                  data: options.data && {
                    ...options.data,
                    filters: options.data.filters?.map(filter => ({
                      ...filter,
                      field: extendAligned(filter.field),
                    })),
                  },
                },
              } satisfies SheetChart)
            );
          },
  };
}

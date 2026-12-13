import { I18n } from '@affine/i18n';

import {
  chartFromSamples,
  chartNumber,
  chartPointLimit,
  type ChartType,
} from './chart-model';
import type { ChartStyle } from './chart-settings';
import type { ChartDataView } from './chart-view';

export type OwnChartRow = { x: string; y: string };

export type OwnChartOptions = {
  title: string;
  type: ChartType;
  rows: OwnChartRow[];
  style?: ChartStyle;
};

export function newOwnChart(type: ChartType = 'bar'): OwnChartOptions {
  return {
    title: '',
    type,
    rows: Array.from({ length: 3 }, () => ({ x: '', y: '' })),
  };
}

export function ownChartSnapshot(options: OwnChartOptions) {
  return chartFromSamples(
    options,
    options.rows.map(({ x, y }, index) => {
      const row = String(index + 1);
      return {
        ref: row,
        label: options.type === 'scatter' ? row : x.trim() || row,
        x: chartNumber(x),
        value: chartNumber(y),
      };
    }),
    'sum',
    false
  );
}

export function ownChartData(
  options: OwnChartOptions,
  update?: (change: (chart: OwnChartOptions) => OwnChartOptions) => boolean
): ChartDataView {
  return {
    columns:
      options.type === 'scatter'
        ? ['X', 'Y']
        : [
            I18n['com.affine.spreadsheet.chart.label'](),
            I18n['com.affine.spreadsheet.chart.value'](),
          ],
    rows: options.rows.map((row, index) => ({
      id: String(index),
      name: String(index + 1),
      cells: (['x', 'y'] as const).map(key => ({
        value: row[key],
        write:
          update &&
          (value =>
            update(chart => ({
              ...chart,
              rows: chart.rows.map((row, i) =>
                i === index
                  ? { ...row, [key]: value.slice(0, key === 'x' ? 100 : 60) }
                  : row
              ),
            }))),
      })),
    })),
    add:
      update && options.rows.length < chartPointLimit
        ? () =>
            update(chart => ({
              ...chart,
              rows: [...chart.rows, { x: '', y: '' }].slice(0, chartPointLimit),
            }))
        : undefined,
  };
}

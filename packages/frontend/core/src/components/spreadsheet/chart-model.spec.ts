import { describe, expect, it } from 'vitest';
import { applyUpdate, Doc, encodeStateAsUpdate } from 'yjs';

import { sheetChartData } from './chart-data-view';
import {
  chartFile,
  chartFromSamples,
  chartRange,
  chartsIn,
  chartSnapshot,
  parseChartFile,
  validChartRanges,
} from './chart-model';
import { newOwnChart, ownChartData, ownChartSnapshot } from './chart-own-data';
import { cellStyle, setCellStyle } from './format';
import { sheetCalculator, sheetMap } from './model';

describe('spreadsheet charts and formats', () => {
  it('keeps values editable directly on the chart without resolving cell addresses', () => {
    let chart = newOwnChart();
    const data = ownChartData(chart, update => {
      chart = update(chart);
      return true;
    });
    data.rows[0].cells[0].write?.('A2');
    data.rows[0].cells[1].write?.('12,5');
    data.rows[1].cells[1].write?.('=B2');
    data.add?.();
    expect(chart.rows).toHaveLength(4);
    expect(ownChartSnapshot(chart).points).toEqual([
      { label: 'A2', value: 12.5 },
    ]);
    expect(ownChartData(chart).rows[0].cells[1].write).toBeUndefined();
  });

  it('opens valid series when a saved chart contains a malformed entry', () => {
    const doc = new Doc();
    try {
      const map = sheetMap({ doc: { yDoc: doc } });
      map.set('chart:broken', '{');
      const options = {
        type: 'bar',
        title: 'Visits',
        labels: 'A2:A5',
        values: 'B2:B5',
      };
      const rangeSeries = [
        null,
        { name: 'Online', y: 'B2:B5', x: 0 },
        { name: 'Invalid', y: [] },
      ];
      map.set(
        'chart:visits',
        JSON.stringify({ kind: 'range', options: { ...options, rangeSeries } })
      );
      expect(chartsIn(map)).toEqual([
        {
          key: 'chart:visits',
          chart: {
            kind: 'range',
            options: {
              ...options,
              rangeSeries: [{ name: 'Online', y: 'B2:B5' }],
            },
          },
        },
      ]);
    } finally {
      doc.destroy();
    }
  });

  it('pairs each named series with horizontal categories, keeping gaps aligned', () => {
    const cells = new Map([
      ['A1', 'Janvier'],
      ['B1', 'Février'],
      ['C1', 'Mars'],
      ['A2', '1'],
      ['C2', '3'],
      ['A3', '4'],
      ['B3', '5'],
      ['C3', '6'],
    ]);
    const read = () =>
      chartSnapshot(
        {
          kind: 'range',
          options: {
            type: 'bar',
            title: 'Budget',
            labels: 'A1:C1',
            values: 'A2:C2',
            rangeSeries: [
              { name: 'Entrées', y: 'A2:C2' },
              { name: 'Sorties', y: 'A3:C3' },
            ],
          },
        },
        key => cells.get(key) ?? ''
      ).points;
    expect(read().filter(p => p.series === 'Entrées')).toEqual([
      { label: 'Janvier', series: 'Entrées', value: 1 },
      { label: 'Mars', series: 'Entrées', value: 3 },
    ]);
    cells.set('B2', '0');
    expect(read().filter(p => p.label === 'Février')).toEqual([
      { label: 'Février', series: 'Entrées', value: 0 },
      { label: 'Février', series: 'Sorties', value: 5 },
    ]);
  });

  it('extends all paired ranges together and rechecks editability on add', () => {
    const doc = new Doc();
    try {
      const map = sheetMap({ doc: { yDoc: doc } });
      const key = 'chart:registrations';
      const chart = {
        kind: 'range' as const,
        options: {
          type: 'bar' as const,
          title: 'Total',
          labels: 'A1:B1',
          values: 'A2:B2',
          series: 'A3:B3',
        },
      };
      map.set(key, JSON.stringify(chart));
      let editable = true;
      const data = sheetChartData(map, key, chart, false, () => editable);
      expect(data.add).toBeDefined();
      editable = false;
      data.add?.();
      expect(chartsIn(map)[0].chart).toEqual(chart);
      editable = true;
      data.add?.();
      // The old action must not overwrite edits made in another open view.
      const updated = chartsIn(map)[0].chart;
      expect(updated).toMatchObject({
        options: { labels: 'A1:C1', values: 'A2:C2', series: 'A3:C3' },
      });
      const changed = {
        ...chart,
        options: { ...chart.options, title: 'Updated' },
      };
      map.set(key, JSON.stringify(changed));
      data.add?.();
      expect(chartsIn(map)[0].chart).toEqual(changed);
    } finally {
      doc.destroy();
    }
  });

  it('does not append a value beyond the last available label', () => {
    const doc = new Doc();
    try {
      const map = sheetMap({ doc: { yDoc: doc } });
      const key = 'chart:limit';
      const chart = {
        kind: 'range' as const,
        options: {
          type: 'bar' as const,
          title: '',
          labels: 'XFC1:XFD1',
          values: 'A2:B2',
        },
      };
      map.set(key, JSON.stringify(chart));
      expect(sheetChartData(map, key, chart, false).add).toBeUndefined();
    } finally {
      doc.destroy();
    }
  });

  it('accepts horizontal and vertical ranges within the grid', () => {
    expect(chartRange(' c4 : A4 ')).toEqual(['A4', 'B4', 'C4']);
    expect(chartRange('Z80:Z79')).toEqual(['Z79', 'Z80']);
    expect(chartRange('A1:B2')).toEqual([]);
    expect(chartRange('XFE81')).toEqual([]);
    expect(chartRange('XFC1048576:XFD1048576')).toEqual([
      'XFC1048576',
      'XFD1048576',
    ]);
    expect(chartRange('A1:A1048576')).toEqual([]);
  });

  it('syncs chart definitions and formatting and imports a portable snapshot', () => {
    const first = new Doc();
    const second = new Doc();
    try {
      const map = sheetMap({ doc: { yDoc: first } });
      const copy = sheetMap({ doc: { yDoc: second } });
      map.set('A1', 'Janvier');
      map.set('B1', '3,5');
      map.set('B2', '=MAX(B1;7)');
      setCellStyle(map, 'B2', 'italic', '1');
      map.set(
        'chart:budget',
        JSON.stringify({
          kind: 'range',
          options: {
            title: 'Budget',
            type: 'line',
            labels: 'A1:A2',
            values: 'B1:B2',
          },
        })
      );
      applyUpdate(second, encodeStateAsUpdate(first));

      expect(cellStyle(copy, 'B2', 'italic')).toBe('1');
      const chart = chartsIn(copy)[0]?.chart;
      expect(chart).toBeDefined();
      if (!chart) return;
      const snapshot = chartSnapshot(
        chart,
        sheetCalculator(address => copy.get(address))
      );
      expect(snapshot.points).toEqual([
        { label: 'Janvier', value: 3.5 },
        { label: 'B2', value: 7 },
      ]);
      expect(parseChartFile(chartFile(snapshot))).toEqual({
        title: snapshot.title,
        type: snapshot.type,
        points: snapshot.points,
      });
      expect(
        parseChartFile(
          '{"format":"affine-spreadsheet-chart-v1","chart":{"title":"Bad","type":"unknown","points":[]}}'
        )
      ).toBeUndefined();
    } finally {
      first.destroy();
      second.destroy();
    }
  });

  it('uses numeric X values for scatter charts and round-trips the snapshot', () => {
    const cells = new Map([
      ['A1', '8,5'],
      ['A2', 'inconnu'],
      ['B1', '10'],
      ['B2', '20'],
    ]);
    const snapshot = chartSnapshot(
      {
        kind: 'range',
        options: {
          title: 'Mesures',
          type: 'scatter',
          labels: 'A1:A2',
          values: 'B1:B2',
        },
      },
      key => cells.get(key) ?? ''
    );
    expect(snapshot.points).toEqual([{ label: 'B1', value: 10, x: 8.5 }]);
    expect(parseChartFile(chartFile(snapshot))).toEqual({
      title: snapshot.title,
      type: snapshot.type,
      points: snapshot.points,
    });
  });

  it('restores named ranges and pairs the X and Y cells of each scatter series', () => {
    const doc = new Doc();
    try {
      const sheet = sheetMap({ doc: { yDoc: doc } });
      for (const [address, value] of [
        ['A2', '1'],
        ['A3', '2'],
        ['B2', '10'],
        ['B3', '20'],
        ['D2', '100'],
        ['E2', '200'],
        ['D3', '30'],
        ['E3', '=SOMME(30;10)'],
      ])
        sheet.set(address, value);
      sheet.set(
        'chart:measures',
        JSON.stringify({
          kind: 'range',
          options: {
            title: 'Mesures',
            type: 'scatter',
            labels: 'A2:A3',
            values: 'B2:B3',
            rangeSeries: [
              { name: 'Essai', y: 'B2:B3' },
              { name: 'Témoin', x: 'D2:E2', y: 'D3:E3' },
            ],
          },
        })
      );
      const { chart } = chartsIn(sheet)[0];
      const read = () =>
        chartSnapshot(
          chart,
          sheetCalculator(key => sheet.get(key))
        );
      expect(read().points).toEqual([
        { label: 'B2', series: 'Essai', x: 1, value: 10 },
        { label: 'B3', series: 'Essai', x: 2, value: 20 },
        { label: 'D3', series: 'Témoin', x: 100, value: 30 },
        { label: 'E3', series: 'Témoin', x: 200, value: 40 },
      ]);
      sheet.set('E3', '50');
      expect(read().points[3]?.value).toBe(50);
    } finally {
      doc.destroy();
    }
  });

  it('groups sheet series by period, hides categories and accumulates each series separately', () => {
    const cells = new Map([
      ['A1', '2026-03-01'],
      ['A2', '2026-02-01'],
      ['A3', '2026-02-08'],
      ['A4', '2026-03-20'],
      ['A5', '2026-01-02'],
      ['B1', '7'],
      ['B2', '3'],
      ['B3', '2'],
      ['B4', '4'],
      ['B5', '100'],
      ['C1', 'Est'],
      ['C2', 'Est'],
      ['C3', 'Ouest'],
      ['C4', 'Ouest'],
      ['C5', 'Est'],
    ]);
    const snapshot = chartSnapshot(
      {
        kind: 'range',
        options: {
          title: 'Ventes',
          type: 'bar',
          labels: 'A1:A5',
          values: 'B1:B5',
          series: 'C1:C5',
          data: {
            period: 'month',
            sort: 'labelAscending',
            cumulative: true,
            hidden: ['2026-01'],
          },
          style: { stacking: 'stacked', height: 'large' },
        },
      },
      key => cells.get(key) ?? ''
    );
    expect(snapshot.points).toEqual([
      { label: '2026-02', series: 'Est', value: 3 },
      { label: '2026-02', series: 'Ouest', value: 2 },
      { label: '2026-03', series: 'Est', value: 10 },
      { label: '2026-03', series: 'Ouest', value: 6 },
    ]);
    expect(
      snapshot.sources?.get(snapshot.points[2])?.map(row => row.ref)
    ).toEqual(['B2', 'B1']);
    expect(parseChartFile(chartFile(snapshot))).toEqual({
      title: snapshot.title,
      type: snapshot.type,
      points: snapshot.points,
      style: snapshot.style,
    });
    expect(chartFile(snapshot)).not.toContain('B1');
  });
});

describe('chart grouping and ranges', () => {
  it('requires filter coverage for every plotted offset', () => {
    const options = {
      title: '',
      type: 'bar' as const,
      labels: '',
      values: 'B2:B3',
      data: { filters: [{ field: 'C2', op: 'empty' as const, value: '' }] },
    };
    expect(validChartRanges(options)).toBe(false);
    options.data.filters[0].field = 'C2:C3';
    expect(validChartRanges(options)).toBe(true);
    expect(
      validChartRanges({
        ...options,
        rangeSeries: [{ name: 'Longer', y: 'B2:B4' }],
      })
    ).toBe(false);
  });

  it('groups domain values by month before filling missing buckets', () => {
    const result = chartFromSamples(
      { type: 'bar', title: '', data: { omitZero: false, period: 'month' } },
      [{ label: '2026-01-01', value: 1, ref: 'A1' }],
      'sum',
      true,
      { categories: ['2026-01-01', '2026-02-01', 'Other'], series: [] }
    );
    expect(result.points).toEqual([
      { label: '2026-01', value: 1 },
      { label: '2026-02', value: 0 },
      { label: 'Other', value: 0 },
    ]);
  });

  it('keeps categories with the same long prefix separate through export', () => {
    const prefix = 'a'.repeat(100);
    const result = chartFromSamples(
      { type: 'bar', title: '' },
      [1, 2].map(value => ({
        label: prefix + value,
        ref: 'A' + value,
        value,
        series: 'Q',
      })),
      'sum',
      true
    );
    expect(result.points.map(p => p.value)).toEqual([1, 2]);
    expect(result.sources?.get(result.points[0])).toHaveLength(1);
    expect(parseChartFile(chartFile(result))?.points).toEqual(result.points);
  });
});

it('checks the byte size of JSON exports containing non-ASCII labels', () => {
  const snapshot = {
    title: '',
    type: 'line' as const,
    points: Array.from({ length: 10000 }, () => ({
      label: 'é'.repeat(100),
      series: 'é'.repeat(100),
      value: 1,
    })),
  };
  expect(() => chartFile(snapshot)).toThrow(RangeError);
});

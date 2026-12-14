import { I18n } from '@affine/i18n';
import { DatabaseBlockDataSource } from '@blocksuite/affine/blocks/database';
import { TableDataManager } from '@blocksuite/affine/blocks/table';
import type {
  DatabaseBlockModel,
  TableBlockModel,
} from '@blocksuite/affine/model';
import { type Store, Text } from '@blocksuite/affine/store';

import {
  type ChartAggregation,
  chartFromSamples,
  chartNumber,
  type ChartSample,
  type ChartSnapshot,
  type ChartType,
  supportsChartSeries,
} from '../../components/spreadsheet/chart-model';
import {
  type ChartDataSettings,
  type ChartSort,
  type ChartStyle,
  passesChartFilters,
} from '../../components/spreadsheet/chart-settings';
import type {
  ChartDataCell,
  ChartDataView,
} from '../../components/spreadsheet/chart-view';

export type TableChartOptions = {
  sourceId: string;
  title: string;
  type: ChartType;
  category: string;
  measure: string;
  aggregation: ChartAggregation;
  header: boolean;
  sort?: ChartSort;
  series?: string;
  data?: ChartDataSettings;
  style?: ChartStyle;
};

const flavours = ['affine:table', 'affine:database'];
const primary = 'title';
const compareOrder = (a: { order: string }, b: { order: string }) =>
  a.order === b.order ? 0 : a.order < b.order ? -1 : 1;

export function chartSources(store: Store) {
  return store.getModelsByFlavour(flavours).map((model, index) => ({
    id: model.id,
    label:
      model.flavour === 'affine:database'
        ? (model as DatabaseBlockModel).props.title.toString() ||
          I18n['com.affine.spreadsheet.chart.database']({
            index: String(index + 1),
          })
        : I18n['com.affine.spreadsheet.chart.table']({
            index: String(index + 1),
          }),
  }));
}

// Normalize tables and databases to the same row and column interface.
// Keep their stable IDs so editing a sorted chart still targets the source row.
export function chartSource(store: Store, id: string, header: boolean) {
  const model = store.getModelById(id);
  if (model?.flavour === 'affine:table') {
    const { rows, columns, cells } = (model as TableBlockModel).props;
    const ordered = Object.values(rows).sort(compareOrder);
    const read = (row: string, column: string) =>
      cells[`${row}:${column}`]?.text.toString() ?? '';
    return {
      table: true,
      choices: undefined,
      name: undefined,
      rows: ordered.slice(header ? 1 : 0).map(row => row.rowId),
      columns: Object.values(columns)
        .sort(compareOrder)
        .map(({ columnId }, index) => ({
          id: columnId,
          label:
            (header && ordered[0] && read(ordered[0].rowId, columnId)) ||
            I18n['com.affine.spreadsheet.chart.column']({
              index: String(index + 1),
            }),
        })),
      read,
    };
  }
  if (model?.flavour === 'affine:database') {
    const database = model as DatabaseBlockModel;
    const { columns, cells } = database.props;
    const titles = new Map(
      database.children.map(row => [row.id, row.text?.toString() ?? ''])
    );
    const choices = new Map(
      columns.map(column => [
        column.id,
        Array.isArray(column.data.options)
          ? new Map(
              column.data.options
                .filter(option => typeof option?.id === 'string')
                .map(option => [option.id, String(option.value ?? option.id)])
            )
          : undefined,
      ])
    );
    const dates = new Set(
      columns.filter(column => column.type === 'date').map(column => column.id)
    );
    return {
      table: false,
      choices,
      name: (row: string) => titles.get(row),
      rows: [...titles.keys()],
      columns: [
        ...(columns.some(column => column.id === primary)
          ? []
          : [{ id: primary, label: I18n['Title']() }]),
        ...columns.map(column => ({ id: column.id, label: column.name })),
      ],
      read(row: string, column: string): string {
        if (column === primary) return titles.get(row) ?? '';
        const value = cells[row]?.[column]?.value;
        const options = choices.get(column);
        if (Array.isArray(value))
          return value.map(key => options?.get(key) ?? String(key)).join(', ');
        if (typeof value === 'string') return options?.get(value) ?? value;
        if (value instanceof Text) return value.toString();
        if (typeof value === 'boolean')
          return value
            ? I18n['com.affine.spreadsheet.yes']()
            : I18n['com.affine.spreadsheet.no']();
        if (typeof value !== 'number' || !Number.isFinite(value)) return '';
        if (!dates.has(column)) return String(value);
        const date = new Date(value);
        if (!Number.isFinite(date.getTime())) return '';
        return [
          date.getFullYear(),
          String(date.getMonth() + 1).padStart(2, '0'),
          String(date.getDate()).padStart(2, '0'),
        ].join('-');
      },
    };
  }
  return undefined;
}

export function tableChartSnapshot(
  store: Store,
  options: TableChartOptions
): ChartSnapshot {
  const { title, type, category, measure, aggregation, sort, series } = options;
  const source = chartSource(store, options.sourceId, options.header);
  if (!source) return { title, type, points: [], style: options.style };
  const grouped = supportsChartSeries(type) && series;
  const samples = source.rows.flatMap((row, index): ChartSample[] => {
    if (!passesChartFilters(options.data, field => source.read(row, field)))
      return [];
    const raw = category ? source.read(row, category).trim() : '';
    return [
      {
        ref: source.table ? String(index + (options.header ? 2 : 1)) : row,
        name: source.name?.(row),
        label: category
          ? raw || I18n['com.affine.spreadsheet.blank']()
          : I18n['com.affine.spreadsheet.row-number']({
              index: String(index + 1),
            }),
        value: chartNumber(source.read(row, measure)),
        ...(grouped && {
          series:
            source.read(row, grouped).trim() ||
            I18n['com.affine.spreadsheet.blank'](),
        }),
        ...(type === 'scatter' && {
          x: category ? chartNumber(raw) : index + 1,
        }),
      },
    ];
  });
  const data = options.data ?? { sort };
  const domain =
    source.choices && (category || grouped)
      ? {
          categories: category
            ? [...(source.choices.get(category)?.values() ?? [])]
            : [],
          series: grouped
            ? [...(source.choices.get(grouped)?.values() ?? [])]
            : [],
        }
      : undefined;
  return chartFromSamples(
    { ...options, data },
    samples,
    aggregation,
    Boolean(category || grouped),
    domain
  );
}

export function defaultTableChart(
  store: Store,
  type: ChartType = 'bar',
  sourceId = chartSources(store)[0]?.id
): TableChartOptions | undefined {
  if (!sourceId) return;
  const source = chartSource(store, sourceId, true);
  if (!source) return;
  const measure = source.columns.find(col =>
    source.rows.some(row => chartNumber(source.read(row, col.id)) !== undefined)
  );
  const category = source.columns.find(col => col.id !== measure?.id);
  return {
    sourceId,
    type,
    title: '',
    category: category?.id ?? '',
    measure: measure?.id ?? '',
    aggregation: measure ? 'sum' : 'count',
    header: source.table,
  };
}

export function tableChartData(
  store: Store,
  options: TableChartOptions
): ChartDataView | undefined {
  const source = chartSource(store, options.sourceId, options.header);
  const model = store.getModelById(options.sourceId);
  if (!source || !model) return;
  const { columns, read, choices: choicesByColumn } = source;
  const modelId = model.id;
  const current = () =>
    !store.readonly && store.getModelById(model.id) === model;
  if (model.flavour === 'affine:table') {
    const table = model as TableBlockModel;
    const cell = (row: string, column: string): ChartDataCell => {
      return {
        value: read(row, column),
        write: store.readonly
          ? undefined
          : value => {
              if (
                !current() ||
                !table.props.rows[row] ||
                !table.props.columns[column]
              )
                return false;
              const entry = table.props.cells[`${row}:${column}`];
              if (entry) entry.text.replace(0, entry.text.length, value);
              else
                table.props.cells[`${row}:${column}`] = {
                  text: new Text(value),
                };
              return true;
            },
      };
    };
    return {
      columns: columns.map(column => column.label),
      rows: source.rows.map((row, index) => ({
        id: row,
        name: String(index + (options.header ? 2 : 1)),
        cells: columns.map(column => cell(row, column.id)),
      })),
      add: store.readonly
        ? undefined
        : () => {
            if (current()) {
              const manager = new TableDataManager(table);
              manager.addRow(manager.rows$.value.length - 1);
            }
          },
    };
  }
  const database = model as DatabaseBlockModel;
  const data = new DatabaseBlockDataSource(database);
  const readonly = data.readonly$.value;
  const byId = new Map(
    database.props.columns.map(column => [column.id, column])
  );
  const children = new Map(database.children.map(child => [child.id, child]));
  function cell(row: string, columnId: string): ChartDataCell {
    const value = read(row, columnId);
    if (readonly) return { value };
    const child = children.get(row);
    const isCurrent = () =>
      current() &&
      !data.readonly$.value &&
      Boolean(child && store.getParent(child)?.id === modelId);
    if (columnId === primary)
      return {
        value,
        write: next => {
          if (!isCurrent() || !child?.text) return false;
          child.text.replace(0, child.text.length, next);
          return true;
        },
      };
    const kind = byId.get(columnId)?.type;
    const update = (next: unknown) => {
      if (
        !isCurrent() ||
        !database.props.columns.some(
          column => column.id === columnId && column.type === kind
        )
      )
        return false;
      data.cellValueChange(row, columnId, next);
      return true;
    };
    switch (kind) {
      case 'number':
        return {
          value,
          write: next => {
            if (!next.trim()) return update(null);
            const numeric = chartNumber(next);
            return numeric !== undefined && update(numeric);
          },
        };
      case 'checkbox':
        return {
          value: String(value === I18n['com.affine.spreadsheet.yes']()),
          type: 'checkbox',
          write: next => update(next === 'true'),
        };
      case 'date':
        return {
          value,
          type: 'date',
          write: next => {
            if (!next) return update(null);
            const stamp = new Date(`${next}T00:00:00`).getTime();
            return Number.isFinite(stamp) && update(stamp);
          },
        };
      case 'select': {
        const choices = [...(choicesByColumn?.get(columnId) ?? [])].map(
          ([value, label]) => ({ value, label })
        );
        const raw = database.props.cells[row]?.[columnId]?.value;
        return {
          value: typeof raw === 'string' ? raw : '',
          choices,
          write: next =>
            (!next || choices.some(option => option.value === next)) &&
            update(next || null),
        };
      }
      case 'rich-text':
        return {
          value,
          write: next => {
            if (!isCurrent()) return false;
            const raw = database.props.cells[row]?.[columnId]?.value;
            if (raw instanceof Text) raw.replace(0, raw.length, next);
            else return update(new Text(next));
            return true;
          },
        };
      default:
        return { value };
    }
  }
  return {
    columns: columns.map(column => column.label),
    rows: source.rows.map((row, index) => ({
      id: row,
      name: String(index + 1),
      cells: columns.map(column => cell(row, column.id)),
    })),
    add: readonly
      ? undefined
      : () => {
          if (current() && !data.readonly$.value) data.rowAdd('end');
        },
  };
}

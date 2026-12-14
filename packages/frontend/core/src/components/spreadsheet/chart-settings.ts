import { I18n } from '@affine/i18n';
export const chartPalettes = {
  colorful: ['#2168d4', '#11856c', '#cb5623', '#7547af', '#ad3260', '#007a8c'],
  blue: ['#2168d4'],
  green: ['#11856c'],
  purple: ['#7547af'],
  orange: ['#cb5623'],
};

export const chartHeights = {
  small: 260,
  medium: 340,
  large: 440,
  extraLarge: 560,
};
export const chartSorts = {
  get source() {
    return I18n['com.affine.spreadsheet.chart.order.source']();
  },
  get labelAscending() {
    return I18n['com.affine.spreadsheet.chart.order.category-asc']();
  },
  get labelDescending() {
    return I18n['com.affine.spreadsheet.chart.order.category-desc']();
  },
  get ascending() {
    return I18n['com.affine.spreadsheet.chart.order.value-asc']();
  },
  get descending() {
    return I18n['com.affine.spreadsheet.chart.order.value-desc']();
  },
};

export type ChartSort = keyof typeof chartSorts;
export type ChartStyle = {
  palette?: keyof typeof chartPalettes;
  height?: keyof typeof chartHeights;
  grid?: 'both' | 'horizontal' | 'vertical' | 'none';
  stacking?: 'grouped' | 'stacked' | 'percent';
  labels?: 'none' | 'value' | 'category' | 'percent';
  legend?: boolean;
  smooth?: boolean;
  gradient?: boolean;
  center?: boolean;
  colorByValue?: boolean;
  xName?: string;
  yName?: string;
  min?: number;
  max?: number;
  reference?: number;
  referenceName?: string;
};

export const chartOperators = {
  get equals() {
    return I18n['com.affine.spreadsheet.chart.filter.equals']();
  },
  get different() {
    return I18n['com.affine.spreadsheet.chart.filter.different']();
  },
  get contains() {
    return I18n['com.affine.spreadsheet.chart.filter.contains']();
  },
  get excludes() {
    return I18n['com.affine.spreadsheet.chart.filter.excludes']();
  },
  get greater() {
    return I18n['com.affine.spreadsheet.chart.filter.greater']();
  },
  get less() {
    return I18n['com.affine.spreadsheet.chart.filter.less']();
  },
  get empty() {
    return I18n['com.affine.spreadsheet.chart.filter.empty']();
  },
  get filled() {
    return I18n['com.affine.spreadsheet.chart.filter.filled']();
  },
};

export type ChartFilter = {
  field: string;
  op: keyof typeof chartOperators;
  value: string;
};

export type ChartDataSettings = {
  filters?: ChartFilter[];
  match?: 'all' | 'any';
  sort?: ChartSort;
  cumulative?: boolean;
  groupLabels?: boolean;
  omitZero?: boolean;
  hidden?: string[];
  hiddenSeries?: string[];
  period?: 'day' | 'month' | 'year';
};

export function chartObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

export function readChartStyle(value: unknown): ChartStyle | undefined {
  if (!chartObject(value)) return;
  const style: ChartStyle = {};
  for (const key of [
    'legend',
    'smooth',
    'gradient',
    'center',
    'colorByValue',
  ] as const) {
    if (typeof value[key] === 'boolean') style[key] = value[key];
  }
  for (const key of ['xName', 'yName', 'referenceName'] as const) {
    if (typeof value[key] === 'string') style[key] = value[key].slice(0, 60);
  }
  for (const key of ['min', 'max', 'reference'] as const) {
    if (typeof value[key] === 'number' && Number.isFinite(value[key]))
      style[key] = value[key];
  }
  const enums = {
    palette: Object.keys(chartPalettes),
    height: Object.keys(chartHeights),
    grid: ['both', 'horizontal', 'vertical', 'none'],
    stacking: ['grouped', 'stacked', 'percent'],
    labels: ['none', 'value', 'category', 'percent'],
  };
  for (const [key, choices] of Object.entries(enums)) {
    const selected = value[key];
    if (typeof selected === 'string' && choices.includes(selected))
      Object.assign(style, { [key]: selected });
  }
  return style;
}

export function readChartDataSettings(
  value: unknown
): ChartDataSettings | undefined {
  if (!chartObject(value)) return;
  const data: ChartDataSettings = {};
  if (value.match === 'all' || value.match === 'any') data.match = value.match;
  if (Array.isArray(value.filters)) {
    data.filters = value.filters.slice(0, 20).flatMap(filter => {
      if (
        !chartObject(filter) ||
        typeof filter.field !== 'string' ||
        typeof filter.op !== 'string' ||
        !Object.hasOwn(chartOperators, filter.op) ||
        typeof filter.value !== 'string'
      )
        return [];
      return [
        {
          field: filter.field.slice(0, 120),
          op: filter.op as ChartFilter['op'],
          value: filter.value.slice(0, 120),
        },
      ];
    });
  }
  if (typeof value.sort === 'string' && Object.hasOwn(chartSorts, value.sort))
    data.sort = value.sort as ChartSort;
  if (
    value.period === 'day' ||
    value.period === 'month' ||
    value.period === 'year'
  )
    data.period = value.period;
  if (typeof value.cumulative === 'boolean') data.cumulative = value.cumulative;
  if (typeof value.groupLabels === 'boolean')
    data.groupLabels = value.groupLabels;
  if (typeof value.omitZero === 'boolean') data.omitZero = value.omitZero;
  for (const key of ['hidden', 'hiddenSeries'] as const) {
    const names = value[key];
    if (Array.isArray(names))
      data[key] = names
        .filter(
          (name): name is string =>
            typeof name === 'string' && (key === 'hidden' || name.length <= 100)
        )
        .slice(0, 200);
  }
  return data;
}

export function passesChartFilters(
  settings: ChartDataSettings | undefined,
  read: (field: string) => string
) {
  if (!settings?.filters?.length) return true;
  const test = ({ field, op, value }: ChartFilter) => {
    const actual = read(field).trim().toLowerCase();
    const target = value.trim().toLowerCase();
    switch (op) {
      case 'equals':
        return actual === target;
      case 'different':
        return actual !== target;
      case 'contains':
        return actual.includes(target);
      case 'excludes':
        return !actual.includes(target);
      case 'empty':
        return !actual;
      case 'filled':
        return Boolean(actual);
      case 'greater':
      case 'less': {
        if (!actual || !target) return false;
        const a = Number(actual.replace(',', '.'));
        const b = Number(target.replace(',', '.'));
        if (Number.isFinite(a) && Number.isFinite(b))
          return op === 'greater' ? a > b : a < b;
        const dates = /^\d{4}-\d{2}-\d{2}$/;
        return (
          dates.test(actual) &&
          dates.test(target) &&
          (op === 'greater' ? actual > target : actual < target)
        );
      }
    }
  };
  return settings.match === 'any'
    ? settings.filters.some(test)
    : settings.filters.every(test);
}

import { I18n } from '@affine/i18n';

import type { ChartPoint, ChartSnapshot } from './chart-model';
import { chartHeights, chartPalettes } from './chart-settings';

export const chartWidth = 640;
export const chartHeight = chartHeights.medium;
const svgNamespace = 'http://www.w3.org/2000/svg';
const numberFormat = new Intl.NumberFormat(undefined, {
  maximumSignificantDigits: 4,
  notation: 'compact',
});
let nextGradient = 0;

type ChartRenderOptions = {
  background?: 'white' | 'dark' | 'transparent' | 'theme';
  hidden?: ReadonlySet<string>;
  onPoint?: (point: ChartPoint) => void;
  onLegend?: (name: string) => void;
};

function pathThrough(positions: [number, number][], smooth = false) {
  return positions
    .map(([x, y], index) => {
      if (!index) return `M ${x} ${y}`;
      if (!smooth) return `L ${x} ${y}`;
      const [previousX, previousY] = positions[index - 1];
      const middle = (previousX + x) / 2;
      return `C ${middle} ${previousY}, ${middle} ${y}, ${x} ${y}`;
    })
    .join(' ');
}

// The on-screen SVG follows the app theme. An exported SVG also needs to
// work in an image viewer where AFFiNE's CSS variables are unavailable.
function chartColors(background: ChartRenderOptions['background']) {
  switch (background) {
    case 'theme':
      return {
        ink: 'var(--affine-text-primary-color, #253247)',
        muted: 'var(--affine-text-secondary-color, #546176)',
        gridColor: 'var(--affine-border-color, #e1e7ef)',
      };
    case 'dark':
      return { ink: '#e5e9f2', muted: '#aab4ca', gridColor: '#3d4658' };
    default:
      return { ink: '#253247', muted: '#546176', gridColor: '#e1e7ef' };
  }
}

export function renderChart(
  chart: ChartSnapshot,
  options: ChartRenderOptions = {}
) {
  const style = chart.style ?? {};
  const height = chartHeights[style.height ?? 'medium'];
  const palette = chartPalettes[style.palette ?? 'colorful'];
  const { ink, muted, gridColor } = chartColors(options.background);
  const svg = document.createElementNS(svgNamespace, 'svg');
  svg.setAttribute('viewBox', `0 0 ${chartWidth} ${height}`);
  svg.setAttribute('width', String(chartWidth));
  svg.setAttribute('height', String(height));
  svg.setAttribute('role', 'img');
  svg.setAttribute(
    'aria-label',
    chart.title || I18n['com.affine.spreadsheet.chart.name']()
  );
  svg.setAttribute('font-family', 'system-ui, sans-serif');

  function draw<K extends keyof SVGElementTagNameMap>(
    tag: K,
    attrs: Record<string, string | number>,
    text?: string,
    parent: SVGElement = svg
  ) {
    const node = document.createElementNS(svgNamespace, tag);
    for (const [key, value] of Object.entries(attrs))
      node.setAttribute(key, String(value));
    if (text !== undefined) node.textContent = text;
    parent.append(node);
    return node;
  }
  function text(
    value: string,
    x: number,
    y: number,
    attrs: Record<string, string | number> = {},
    parent?: SVGElement
  ) {
    return draw(
      'text',
      { x, y, fill: muted, 'font-size': 12, ...attrs },
      value,
      parent
    );
  }
  function action(node: SVGElement, label: string, run?: () => void) {
    draw('title', {}, label, node);
    if (!run) return;
    node.setAttribute('tabindex', '0');
    node.setAttribute('role', 'button');
    node.setAttribute('aria-label', label);
    node.style.cursor = 'pointer';
    node.addEventListener('click', event => {
      event.stopPropagation();
      run();
    });
    node.addEventListener('keydown', event => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.stopPropagation();
      event.preventDefault();
      run();
    });
  }
  function mark(node: SVGElement, point: ChartPoint) {
    const info =
      point.x === undefined
        ? [point.label, point.series, point.value]
            .filter(value => value !== undefined)
            .join(' · ')
        : [point.label, point.series, `X : ${point.x}`, `Y : ${point.value}`]
            .filter(value => value !== undefined)
            .join(' · ');
    const select = options.onPoint;
    const rows = chart.sources?.get(point);
    action(
      node,
      info,
      select && rows?.length ? () => select(point) : undefined
    );
  }
  const circular = chart.type === 'pie' || chart.type === 'donut';
  const horizontal = chart.type === 'horizontalBar';
  const bars = chart.type === 'bar' || horizontal;
  const line = chart.type === 'line' || chart.type === 'area';
  const scatter = chart.type === 'scatter';
  const points = chart.points.filter(({ value }) => !circular || value > 0);
  const series = [
    ...new Set(
      points
        .map(point => point.series)
        .filter((name): name is string => name !== undefined)
    ),
  ];
  const legend = circular
    ? [...new Set(points.map(point => point.label))]
    : series;
  const showLegend = (style.legend ?? true) && legend.length > 0;
  const visible = points.filter(
    point => !options.hidden?.has(circular ? point.label : (point.series ?? ''))
  );
  const scale =
    points.reduce((max, point) => Math.max(max, Math.abs(point.value)), 0) || 1;
  const minValue = points.reduce(
    (min, point) => Math.min(min, point.value / scale),
    Infinity
  );
  const maxValue = points.reduce(
    (max, point) => Math.max(max, point.value / scale),
    -Infinity
  );
  const color = (index: number) => palette[index % palette.length];
  const opacity = (value: number) =>
    style.colorByValue &&
    maxValue > minValue &&
    (bars || circular) &&
    palette.length === 1
      ? 0.3 + 0.7 * ((value / scale - minValue) / (maxValue - minValue))
      : 1;

  if (options.background !== 'theme' && options.background !== 'transparent')
    draw('rect', {
      width: chartWidth,
      height,
      rx: 12,
      fill: options.background === 'dark' ? '#171b24' : '#fff',
    });
  text(
    chart.title.slice(0, 58) || I18n['com.affine.spreadsheet.chart.name'](),
    22,
    35,
    {
      fill: ink,
      'font-size': 20,
      'font-weight': 600,
    }
  );
  const plotRight = showLegend ? 438 : 600;
  const plotTop = 64;
  const plotBottom = height - (style.xName ? 73 : 55);
  const plotLeft = horizontal ? 125 : 78;
  if (showLegend) {
    const count = Math.floor((height - 82) / 24);
    legend.slice(0, count).forEach((name, index) => {
      const y = 73 + index * 24;
      const group = draw('g', {
        opacity: options.hidden?.has(name) ? 0.45 : 1,
      });
      draw(
        'rect',
        { x: 468, y: y - 11, width: 156, height: 23, fill: 'transparent' },
        undefined,
        group
      );
      draw(
        'rect',
        { x: 469, y: y - 3, width: 10, height: 10, fill: color(index) },
        undefined,
        group
      );
      text(name.slice(0, 22), 486, y + 6, { fill: ink }, group);
      const toggle = options.onLegend;
      action(group, name, toggle ? () => toggle(name) : undefined);
      if (toggle)
        group.setAttribute('aria-pressed', String(!options.hidden?.has(name)));
    });
    if (legend.length > count)
      text(
        I18n['com.affine.spreadsheet.chart.more-categories']({
          total: String(legend.length - count),
        }),
        486,
        height - 19
      );
  }
  if (!visible.length) {
    const message = points.length
      ? I18n['com.affine.spreadsheet.chart.no-categories']()
      : circular
        ? I18n['com.affine.spreadsheet.chart.no-positive']()
        : I18n['com.affine.spreadsheet.chart.no-numbers']();
    text(message, (plotLeft + plotRight) / 2, height / 2, {
      'text-anchor': 'middle',
    });
    return svg;
  }
  if (chart.type === 'number') {
    const point = visible[0];
    mark(
      text(numberFormat.format(point.value), 320, height * 0.55, {
        'text-anchor': 'middle',
        fill: color(0),
        'font-size': 54,
        'font-weight': 700,
      }),
      point
    );
    text(point.label, 320, height * 0.69, {
      'text-anchor': 'middle',
      'font-size': 18,
    });
    return svg;
  }
  if (circular) {
    const cx = showLegend ? 228 : chartWidth / 2;
    const cy = (height + 44) / 2;
    const radius = Math.min(140, (height - 91) / 2);
    const inner = chart.type === 'donut' ? radius * 0.55 : 0;
    const total = visible.reduce((sum, point) => sum + point.value / scale, 0);
    const at = (angle: number, r: number) =>
      `${cx + r * Math.cos(angle)} ${cy + r * Math.sin(angle)}`;
    let start = -Math.PI / 2;
    for (const point of visible) {
      const ratio = point.value / scale / total;
      const radians = ratio * 2 * Math.PI;
      if (radians <= 0) continue;
      const end = start + radians;
      const fill = color(legend.indexOf(point.label));
      const shade = opacity(point.value);
      const gap = visible.length > 1 ? Math.min(0.01, radians / 8) : 0;
      const begin = start + gap;
      const finish = end - gap;
      const big = finish - begin > Math.PI ? 1 : 0;
      const arc = `M ${at(begin, radius)} A ${radius} ${radius} 0 ${big} 1 ${at(finish, radius)}`;
      const d = inner
        ? `${arc} L ${at(finish, inner)} A ${inner} ${inner} 0 ${big} 0 ${at(begin, inner)} Z`
        : `${arc} L ${cx} ${cy} Z`;
      const slice =
        radians >= Math.PI * 2 - 1e-10
          ? inner
            ? draw('circle', {
                cx,
                cy,
                r: (radius + inner) / 2,
                fill: 'none',
                stroke: fill,
                'stroke-width': radius - inner,
                opacity: shade,
              })
            : draw('circle', { cx, cy, r: radius, fill, opacity: shade })
          : draw('path', { d, fill, opacity: shade });
      mark(slice, point);
      const middle = (start + end) / 2;
      if (
        style.labels &&
        style.labels !== 'none' &&
        (ratio >= 0.045 || visible.length < 5)
      ) {
        const r = inner ? (inner + radius) / 2 : radius * 0.68;
        const label =
          style.labels === 'percent'
            ? `${Math.round(ratio * 100)} %`
            : style.labels === 'category'
              ? point.label.slice(0, 13)
              : numberFormat.format(point.value);
        text(label, cx + r * Math.cos(middle), cy + r * Math.sin(middle) + 4, {
          'text-anchor': 'middle',
          fill: '#fff',
          stroke: '#273242',
          'stroke-width': 2,
          'paint-order': 'stroke',
          'pointer-events': 'none',
        });
      }
      start = end;
    }
    if (inner && style.center)
      text(numberFormat.format(total * scale), cx, cy + 6, {
        'text-anchor': 'middle',
        fill: ink,
        'font-size': 20,
        'font-weight': 600,
      });
    return svg;
  }

  const groups: { label: string; points: ChartPoint[] }[] = [];
  const byCategory = new Map<string, ChartPoint[]>();
  for (const point of visible) {
    if (scatter || !series.length) {
      groups.push({ label: point.label, points: [point] });
      continue;
    }
    let points = byCategory.get(point.label);
    if (!points) {
      byCategory.set(point.label, (points = []));
      groups.push({ label: point.label, points });
    }
    points.push(point);
  }
  const activeSeries = series.filter(name => !options.hidden?.has(name));
  const stacked =
    bars &&
    series.length > 0 &&
    (style.stacking === 'stacked' || style.stacking === 'percent');
  const percent = stacked && style.stacking === 'percent';
  const marks = groups.map(group => {
    let positive = 0;
    let negative = 0;
    const positiveTotal = percent
      ? group.points.reduce(
          (sum, point) => sum + Math.max(0, point.value / scale),
          0
        )
      : 1;
    const negativeTotal = percent
      ? group.points.reduce(
          (sum, point) => sum - Math.min(0, point.value / scale),
          0
        )
      : 1;
    return group.points.map(point => {
      const ratio = point.value / scale;
      const value = ratio / ((ratio < 0 ? negativeTotal : positiveTotal) || 1);
      let from = 0;
      if (stacked) {
        if (value < 0) {
          from = negative;
          negative += value;
        } else {
          from = positive;
          positive += value;
        }
      }
      return { point, from, to: from + value };
    });
  });
  let min = 0;
  let max = 0;
  for (const group of marks)
    for (const mark of group) {
      min = Math.min(min, mark.to);
      max = Math.max(max, mark.to);
    }
  if (!percent) {
    const requestedMin = style.min === undefined ? min : style.min / scale;
    const requestedMax = style.max === undefined ? max : style.max / scale;
    if (
      Number.isFinite(requestedMax - requestedMin) &&
      requestedMin < requestedMax
    ) {
      min = requestedMin;
      max = requestedMax;
    }
  }
  if (min === max) max = 1;
  const x = (fraction: number) => plotLeft + (plotRight - plotLeft) * fraction;
  const y = (fraction: number) =>
    plotBottom - (plotBottom - plotTop) * fraction;
  const position = (value: number) =>
    (horizontal ? x : y)(Math.max(0, Math.min(1, (value - min) / (max - min))));
  const grid =
    style.grid ?? (horizontal ? 'vertical' : scatter ? 'both' : 'horizontal');
  const verticalGrid = grid === 'vertical' || grid === 'both';
  const horizontalGrid = grid === 'horizontal' || grid === 'both';
  const numberLabel = (value: number) =>
    percent
      ? `${Math.round(value * 100)} %`
      : numberFormat.format(value * scale);
  for (let index = 0; index <= 4; index++) {
    const value = min + ((max - min) * index) / 4;
    const at = position(value);
    if (horizontal) {
      if (verticalGrid)
        draw('path', {
          d: `M ${at} ${plotTop} V ${plotBottom}`,
          stroke: gridColor,
        });
      text(numberLabel(value), at, plotBottom + 21, {
        'text-anchor': 'middle',
      });
    } else {
      if (horizontalGrid)
        draw('path', {
          d: `M ${plotLeft} ${at} H ${plotRight}`,
          stroke: gridColor,
        });
      text(numberLabel(value), plotLeft - 7, at + 4, { 'text-anchor': 'end' });
    }
  }
  const base = position(0);
  draw('path', {
    d: horizontal
      ? `M ${base} ${plotTop} V ${plotBottom}`
      : `M ${plotLeft} ${base} H ${plotRight}`,
    stroke: '#99a4b9',
  });
  if (!percent && style.reference !== undefined) {
    const reference = style.reference / scale;
    if (reference >= min && reference <= max) {
      const point = position(reference);
      draw('path', {
        d: horizontal
          ? `M ${point} ${plotTop} V ${plotBottom}`
          : `M ${plotLeft} ${point} H ${plotRight}`,
        stroke: color(0),
        'stroke-dasharray': '5 4',
        'stroke-width': 1.5,
      });
      text(
        style.referenceName || numberLabel(reference),
        horizontal ? point + 4 : plotRight - 4,
        horizontal ? plotTop + 12 : point - 5,
        { fill: ink, 'text-anchor': horizontal ? 'start' : 'end' }
      );
    }
  }
  if (style.xName)
    text(style.xName, (plotLeft + plotRight) / 2, height - 14, {
      'text-anchor': 'middle',
    });
  if (style.yName)
    text(style.yName, 19, (plotBottom + plotTop) / 2, {
      'text-anchor': 'middle',
      transform: `rotate(-90 19 ${(plotBottom + plotTop) / 2})`,
    });

  const xValues = visible.map((point, index) => point.x ?? index + 1);
  const xScale =
    xValues.reduce((max, value) => Math.max(max, Math.abs(value)), 0) || 1;
  const minX = xValues.reduce(
    (min, value) => Math.min(min, value / xScale),
    Infinity
  );
  const maxX = xValues.reduce(
    (max, value) => Math.max(max, value / xScale),
    -Infinity
  );
  const plotX = (value: number) =>
    x(minX === maxX ? 0.5 : 0.015 + (0.97 * (value - minX)) / (maxX - minX));
  const center = (index: number) =>
    horizontal
      ? y(1 - (index + 0.5) / groups.length)
      : x((index + 0.5) / groups.length);
  if (scatter) {
    const count = minX === maxX ? 1 : 5;
    for (let index = 0; index < count; index++) {
      const value = minX + ((maxX - minX) * index) / 4;
      const at = plotX(value);
      if (verticalGrid)
        draw('path', {
          d: `M ${at} ${plotTop} V ${plotBottom}`,
          stroke: gridColor,
        });
      text(numberFormat.format(value * xScale), at, plotBottom + 21, {
        'text-anchor': 'middle',
      });
    }
  } else {
    for (const [index, group] of groups.entries()) {
      if (index % Math.ceil(groups.length / (horizontal ? 10 : 6)) !== 0)
        continue;
      const at = center(index);
      if (horizontal) {
        if (horizontalGrid)
          draw('path', {
            d: `M ${plotLeft} ${at} H ${plotRight}`,
            stroke: gridColor,
          });
        text(group.label.slice(0, 15), plotLeft - 7, at + 4, {
          'text-anchor': 'end',
        });
      } else {
        if (verticalGrid)
          draw('path', {
            d: `M ${at} ${plotTop} V ${plotBottom}`,
            stroke: gridColor,
          });
        text(group.label.slice(0, 12), at, plotBottom + 21, {
          'text-anchor': 'middle',
        });
      }
    }
  }
  if (line) {
    for (const name of series.length ? activeSeries : [undefined]) {
      const fill = color(name === undefined ? 0 : series.indexOf(name));
      const segments: [number, number][][] = [[]];
      marks.forEach((group, index) => {
        const hit = group.find(({ point }) => point.series === name);
        if (hit)
          segments[segments.length - 1].push([center(index), position(hit.to)]);
        else if (segments[segments.length - 1].length) segments.push([]);
      });
      let areaFill = fill;
      if (style.gradient) {
        const id = `chart-gradient-${++nextGradient}`;
        const defs = draw('defs', {});
        const gradient = draw(
          'linearGradient',
          { id, x1: 0, x2: 0, y1: 0, y2: 1 },
          undefined,
          defs
        );
        draw(
          'stop',
          { offset: 0, 'stop-color': fill, 'stop-opacity': 0.55 },
          undefined,
          gradient
        );
        draw(
          'stop',
          { offset: 1, 'stop-color': fill, 'stop-opacity': 0.06 },
          undefined,
          gradient
        );
        areaFill = `url(#${id})`;
      }
      for (const segment of segments) {
        if (!segment.length) continue;
        const start = segment[0][0];
        const end = segment[segment.length - 1][0];
        const path = pathThrough(segment, style.smooth);
        if (style.gradient || (chart.type === 'area' && style.smooth))
          draw('path', {
            d: `${path} L ${end} ${base} L ${start} ${base} Z`,
            fill: areaFill,
            'fill-opacity': style.gradient ? 1 : 0.25,
          });
        else if (chart.type === 'area')
          draw('polygon', {
            points: `${start},${base} ${segment.map(([x, y]) => `${x},${y}`).join(' ')} ${end},${base}`,
            fill,
            'fill-opacity': 0.25,
          });
        draw('path', {
          d: path,
          fill: 'none',
          stroke: fill,
          'stroke-width': 2.5,
        });
      }
    }
  }
  const thickness =
    ((horizontal ? plotBottom - plotTop : plotRight - plotLeft) * 0.74) /
    groups.length /
    (stacked ? 1 : activeSeries.length || 1);
  for (const [index, group] of marks.entries())
    for (const { point, from, to } of group) {
      const seriesIndex =
        point.series === undefined ? 0 : series.indexOf(point.series);
      const fill = color(
        point.series === undefined && bars ? index : seriesIndex
      );
      const offset =
        bars && point.series !== undefined && !stacked
          ? (activeSeries.indexOf(point.series) -
              (activeSeries.length - 1) / 2) *
            thickness
          : 0;
      const cat = scatter
        ? plotX((point.x ?? index + 1) / xScale)
        : center(index) + offset;
      const at = position(to);
      if (bars) {
        const start = Math.min(at, position(from));
        const length = Math.max(1, Math.abs(at - position(from)));
        const attrs = horizontal
          ? {
              x: start,
              y: cat - thickness / 2,
              width: length,
              height: thickness,
            }
          : {
              x: cat - thickness / 2,
              y: start,
              width: thickness,
              height: length,
            };
        mark(
          draw('rect', { ...attrs, fill, opacity: opacity(point.value) }),
          point
        );
      } else
        mark(
          draw('circle', {
            cx: cat,
            cy: at,
            r: visible.length > 30 ? 3 : 4,
            fill,
          }),
          point
        );
      if (style.labels && style.labels !== 'none' && visible.length <= 60) {
        const label =
          style.labels === 'category'
            ? point.label.slice(0, 12)
            : percent
              ? numberLabel(to - from)
              : numberFormat.format(point.value);
        const centered = stacked ? (at + position(from)) / 2 : at;
        text(
          label,
          horizontal ? centered + (stacked ? 0 : to < 0 ? -4 : 4) : cat,
          horizontal ? cat + 4 : centered - (stacked ? 0 : 6),
          {
            'text-anchor':
              !horizontal || stacked ? 'middle' : to < 0 ? 'end' : 'start',
            'font-size': 10,
            'pointer-events': 'none',
            ...(stacked && {
              fill: '#fff',
              stroke: '#273242',
              'stroke-width': 2,
              'paint-order': 'stroke',
            }),
          }
        );
      }
    }
  return svg;
}

export function svgFile(svg: SVGSVGElement) {
  return new Blob([new XMLSerializer().serializeToString(svg)], {
    type: 'image/svg+xml;charset=utf-8',
  });
}

export async function chartPng(svg: SVGSVGElement) {
  const url = URL.createObjectURL(svgFile(svg));
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = Number(svg.getAttribute('width') ?? chartWidth) * 2;
    canvas.height = Number(svg.getAttribute('height') ?? chartHeight) * 2;
    const context = canvas.getContext('2d');
    if (!context)
      throw new Error(I18n['com.affine.spreadsheet.chart.canvas-error']());
    context.drawImage(image, 0, 0, canvas.width, canvas.height);
    return await new Promise<Blob>((resolve, reject) =>
      canvas.toBlob(
        blob =>
          blob
            ? resolve(blob)
            : reject(
                new Error(I18n['com.affine.spreadsheet.chart.png-error']())
              ),
        'image/png'
      )
    );
  } finally {
    URL.revokeObjectURL(url);
  }
}

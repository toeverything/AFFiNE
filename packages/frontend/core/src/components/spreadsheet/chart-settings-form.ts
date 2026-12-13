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
  const data = section('Tri et regroupement');
  const sort = select(data.fields, 'Trier par', chartSorts);
  const period = select(data.fields, 'Regrouper les dates', {
    none: 'Aucun',
    day: 'Jour',
    month: 'Mois',
    year: 'Année',
  });
  const groupLabels = configuration.sheet
    ? check(data.fields, 'Regrouper les libellés identiques')
    : undefined;
  const omitZero = check(data.fields, 'Masquer les valeurs nulles');
  const cumulative = check(data.fields, 'Valeurs cumulées');
  const groups = document.createElement('div');
  groups.className = 'spreadsheet-chart-groups';
  data.fields.append(groups);

  const picker = chartTypePicker(type);
  const style = section('Apparence');
  style.node.open = true;
  const palette = select(style.fields, 'Palette', {
    colorful: 'Multicolore',
    blue: 'Bleu',
    green: 'Vert',
    purple: 'Violet',
    orange: 'Orange',
  });
  const height = select(style.fields, 'Hauteur', {
    small: 'Petite',
    medium: 'Moyenne',
    large: 'Grande',
    extraLarge: 'Très grande',
  });
  const grid = select(style.fields, 'Quadrillage', {
    horizontal: 'Horizontal',
    vertical: 'Vertical',
    both: 'Les deux axes',
    none: 'Aucun',
  });
  const stacking = select(style.fields, 'Disposition des barres', {
    grouped: 'Groupées',
    stacked: 'Empilées',
    percent: 'Empilées à 100 %',
  });
  const labels = select(style.fields, 'Étiquettes', {
    none: 'Aucune',
    value: 'Valeur',
    category: 'Catégorie',
    percent: 'Pourcentage',
  });
  const legend = check(style.fields, 'Afficher la légende');
  const center = check(style.fields, 'Afficher le total au centre');
  const smooth = check(style.fields, 'Lisser les courbes');
  const gradient = check(style.fields, 'Dégradé sous la courbe');
  const colorByValue = check(
    style.fields,
    'Intensité de couleur selon la valeur'
  );
  const xName = axisName(style.fields, 'Nom de l’axe X');
  const yName = axisName(style.fields, 'Nom de l’axe Y');
  const scale = section('Échelle et repère');
  function numberField(title: string, placeholder: string) {
    const input = document.createElement('input');
    input.inputMode = 'decimal';
    input.placeholder = placeholder;
    return field(scale.fields, title, input);
  }
  const min = numberField('Borne minimale', 'Automatique');
  const max = numberField('Borne maximale', 'Automatique');
  const reference = numberField('Valeur du repère', 'Facultatif');
  const referenceName = axisName(scale.fields, 'Nom du repère');
  function validateScale() {
    const lower = chartNumber(min.value);
    const upper = chartNumber(max.value);
    for (const input of [min, max, reference]) {
      input.setCustomValidity(
        !input.parentElement?.hidden &&
          !scale.node.hidden &&
          input.value.trim() &&
          chartNumber(input.value) === undefined
          ? 'Saisis un nombre.'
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
        'La borne maximale doit dépasser la borne minimale.'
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
        'Catégories visibles',
        [...new Set(points.map(point => point.label))],
        hidden,
      ],
      [
        'Séries visibles',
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

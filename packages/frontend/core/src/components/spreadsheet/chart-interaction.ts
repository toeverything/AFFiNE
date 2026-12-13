import { downloadBlob } from '@affine/core/utils/resource';

import { chartPng, renderChart, svgFile } from './chart-image';
import type { ChartPoint, ChartSample, ChartSnapshot } from './chart-model';

export function chartButton(text: string, action: () => void | Promise<void>) {
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'spreadsheet-action';
  button.textContent = text;
  button.onclick = action;
  return button;
}

function chartDialog(title: string, className = '') {
  const dialog = document.createElement('dialog');
  dialog.className = `spreadsheet-chart-dialog ${className}`.trim();
  dialog.setAttribute('aria-label', title);
  dialog.addEventListener('close', () => dialog.remove());
  const heading = document.createElement('h2');
  heading.textContent = title;
  dialog.append(heading);
  return dialog;
}

export function chartFileName(title: string) {
  return (
    title
      .replace(/[^\p{L}\p{N}_ -]/gu, '')
      .trim()
      .slice(0, 60) || 'Graphique'
  );
}

export function openChartExport(
  snapshot: ChartSnapshot,
  hidden?: ReadonlySet<string>
) {
  const dialog = chartDialog('Exporter le graphique');
  const background = document.createElement('select');
  const label = document.createElement('label');
  label.append('Arrière-plan', background);
  for (const [value, text] of [
    ['white', 'Clair'],
    ['dark', 'Sombre'],
    ['transparent', 'Transparent'],
  ]) {
    const option = document.createElement('option');
    option.value = value;
    option.textContent = text;
    background.append(option);
  }
  const preview = document.createElement('div');
  preview.className = 'spreadsheet-chart-export-preview';
  const image = () =>
    renderChart(snapshot, {
      hidden,
      background: background.value as 'white' | 'dark' | 'transparent',
    });
  const refresh = () => preview.replaceChildren(image());
  background.onchange = refresh;
  refresh();
  const actions = document.createElement('div');
  actions.className = 'spreadsheet-chart-toolbar';
  const status = document.createElement('p');
  status.setAttribute('role', 'status');
  status.className = 'spreadsheet-chart-status';
  const filename = chartFileName(snapshot.title);
  const exportAction = (title: string, action: () => void | Promise<void>) =>
    chartButton(title, async () => {
      try {
        status.textContent = '';
        await action();
      } catch {
        status.textContent = 'Export impossible avec ce navigateur.';
      }
    });
  if (typeof ClipboardItem !== 'undefined' && navigator.clipboard?.write) {
    actions.append(
      exportAction('Copier en PNG', async () => {
        await navigator.clipboard.write([
          new ClipboardItem({ 'image/png': chartPng(image()) }),
        ]);
        status.textContent = 'Image copiée.';
      })
    );
  }
  actions.append(
    exportAction('Télécharger PNG', async () =>
      downloadBlob(await chartPng(image()), `${filename}.png`)
    ),
    exportAction('Télécharger SVG', () =>
      downloadBlob(svgFile(image()), `${filename}.svg`)
    ),
    chartButton('Fermer', () => dialog.close())
  );
  dialog.append(label, preview, actions, status);
  document.body.append(dialog);
  dialog.showModal();
}

export function expandChart(
  snapshot: ChartSnapshot,
  visible: ReadonlySet<string>,
  referenceName: string
) {
  const dialog = chartDialog(
    snapshot.title || 'Graphique',
    'spreadsheet-chart-expanded'
  );
  const preview = document.createElement('div');
  preview.className = 'spreadsheet-chart-export-preview';
  const hidden = new Set(visible);
  const draw = () =>
    preview.replaceChildren(
      interactiveChart(snapshot, hidden, draw, referenceName, 'theme')
    );
  draw();
  dialog.append(
    preview,
    chartButton('Fermer', () => dialog.close())
  );
  document.body.append(dialog);
  dialog.showModal();
}

function openDetails(
  point: ChartPoint,
  rows: ChartSample[],
  referenceName: string
) {
  const suffix = point.series ? ` · ${point.series}` : '';
  const dialog = chartDialog(
    `Données · ${point.label}${suffix}`,
    'spreadsheet-chart-details'
  );
  const table = document.createElement('table');
  const columns = [
    referenceName,
    'Catégorie',
    ...(point.series === undefined ? [] : ['Série']),
    'Valeur',
  ];
  const heading = table.createTHead().insertRow();
  for (const name of columns) {
    const cell = document.createElement('th');
    cell.scope = 'col';
    cell.textContent = name;
    heading.append(cell);
  }
  const body = table.createTBody();
  const actions = document.createElement('div');
  actions.className = 'spreadsheet-chart-toolbar';
  const status = document.createElement('p');
  status.setAttribute('role', 'status');
  const pageSize = 50;
  let page = 0;
  const previous = chartButton('Précédent', () => {
    page--;
    refresh();
  });
  const next = chartButton('Suivant', () => {
    page++;
    refresh();
  });
  function fields(row: ChartSample) {
    return [
      row.name || row.ref,
      row.label,
      ...(point.series === undefined ? [] : [row.series ?? '']),
      String(row.value ?? ''),
    ];
  }
  function refresh() {
    const first = page * pageSize;
    body.replaceChildren();
    for (const row of rows.slice(first, first + pageSize)) {
      const line = body.insertRow();
      for (const value of fields(row)) line.insertCell().textContent = value;
    }
    previous.disabled = !page;
    next.disabled = first + pageSize >= rows.length;
    status.textContent = `${first + 1}–${Math.min(first + pageSize, rows.length)} sur ${rows.length}`;
  }
  actions.append(
    previous,
    next,
    chartButton('Exporter les lignes en CSV', () => {
      const escaped = (value: string) => `"${value.replaceAll('"', '""')}"`;
      const csv = [columns, ...rows.map(fields)]
        .map(row => row.map(escaped).join(';'))
        .join('\r\n');
      return downloadBlob(
        new Blob(['\uFEFF', csv], { type: 'text/csv;charset=utf-8' }),
        `${chartFileName(point.label)}.csv`
      ).catch(() => {
        status.textContent = 'Export impossible avec ce navigateur.';
      });
    }),
    chartButton('Fermer', () => dialog.close())
  );
  refresh();
  dialog.append(table, status, actions);
  document.body.append(dialog);
  dialog.showModal();
}

export function interactiveChart(
  snapshot: ChartSnapshot,
  hidden: Set<string>,
  refresh: () => void,
  referenceName: string,
  background?: 'theme'
) {
  return renderChart(snapshot, {
    background,
    hidden,
    onLegend(name) {
      if (hidden.has(name)) hidden.delete(name);
      else hidden.add(name);
      refresh();
    },
    onPoint(point) {
      const rows = snapshot.sources?.get(point);
      if (rows?.length) openDetails(point, rows, referenceName);
    },
  });
}

import { I18n } from '@affine/i18n';

import { renderChart } from './chart-image';
import { type ChartSnapshot, chartTypes } from './chart-model';

let editorCount = 0;

export function createChartEditor(
  dialog: HTMLDialogElement,
  snapshot: () => ChartSnapshot
) {
  dialog.classList.add('spreadsheet-chart-config');
  const id = 'chart-editor-' + ++editorCount;
  const heading = document.createElement('h2');
  heading.id = id;
  dialog.setAttribute('aria-labelledby', id);
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'spreadsheet-action spreadsheet-chart-close';
  close.textContent = '×';
  close.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.chart.settings-close']()
  );
  close.onclick = () => {
    if (dialog.dispatchEvent(new Event('cancel', { cancelable: true })))
      dialog.close();
  };
  const header = document.createElement('header');
  header.className = 'spreadsheet-chart-header';
  header.append(heading, close);

  const preview = document.createElement('div');
  preview.className = 'spreadsheet-chart-draft';
  const previewTitle = document.createElement('h3');
  previewTitle.textContent = I18n['com.affine.spreadsheet.chart.preview']();
  const plot = document.createElement('div');
  preview.append(previewTitle, plot);

  const form = document.createElement('form');
  form.className = 'spreadsheet-chart-form';
  const tabs = document.createElement('div');
  tabs.className = 'spreadsheet-chart-settings-tabs';
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute(
    'aria-label',
    I18n['com.affine.spreadsheet.chart.settings-name']()
  );
  const sections = [
    I18n['com.affine.spreadsheet.chart.data'](),
    I18n['com.affine.spreadsheet.chart.style'](),
  ].map((label, index) => {
    const tab = document.createElement('button');
    tab.type = 'button';
    tab.textContent = label;
    tab.id = `${id}-tab-${index}`;
    tab.setAttribute('role', 'tab');
    const panel = document.createElement('div');
    panel.className = 'spreadsheet-chart-settings-pane';
    panel.id = `${id}-pane-${index}`;
    panel.setAttribute('role', 'tabpanel');
    panel.setAttribute('aria-labelledby', tab.id);
    tab.setAttribute('aria-controls', panel.id);
    tab.onclick = () => select(index);
    tab.onkeydown = event => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key))
        return;
      event.preventDefault();
      select(event.key === 'Home' ? 0 : event.key === 'End' ? 1 : 1 - index);
      sections.find(({ tab }) => tab.tabIndex === 0)?.tab.focus();
    };
    tabs.append(tab);
    return { tab, panel };
  });
  const [data, style] = sections.map(({ panel }) => panel);
  form.append(tabs, data, style);

  function select(index: number) {
    for (const [position, { tab, panel }] of sections.entries()) {
      const active = position === index;
      tab.setAttribute('aria-selected', String(active));
      tab.tabIndex = active ? 0 : -1;
      panel.hidden = !active;
    }
  }

  form.addEventListener(
    'invalid',
    event => {
      if (!(event.target instanceof HTMLElement)) return;
      select(style.contains(event.target) ? 1 : 0);
      for (
        let node = event.target.parentElement;
        node && node !== form;
        node = node.parentElement
      )
        if (node instanceof HTMLDetailsElement) node.open = true;
    },
    true
  );

  function updatePreview() {
    plot.replaceChildren(renderChart(snapshot(), { background: 'theme' }));
  }
  let pending = false;
  function schedulePreview() {
    if (pending) return;
    pending = true;
    queueMicrotask(() => {
      pending = false;
      if (dialog.open) updatePreview();
    });
  }
  form.addEventListener('input', schedulePreview);
  form.addEventListener('change', schedulePreview);
  form.addEventListener('click', schedulePreview);
  const layout = document.createElement('div');
  layout.className = 'spreadsheet-chart-editor-layout';
  layout.append(preview, form);
  dialog.append(header, layout);
  select(0);

  return { heading, form, data, style, select, updatePreview };
}

export function chartTypePicker(select: HTMLSelectElement) {
  const group = document.createElement('fieldset');
  group.className = 'spreadsheet-chart-type';
  const title = document.createElement('legend');
  title.textContent = I18n['com.affine.spreadsheet.chart.type']();
  select.hidden = true;
  select.setAttribute('aria-label', title.textContent);
  const tiles = document.createElement('div');
  for (const [value, name] of Object.entries(chartTypes)) {
    const tile = document.createElement('button');
    tile.type = 'button';
    tile.textContent = name;
    tile.dataset.type = value;
    tile.onclick = () => {
      select.value = value;
      select.dispatchEvent(new Event('change', { bubbles: true }));
    };
    tiles.append(tile);
  }
  group.append(title, select, tiles);
  return {
    group,
    update() {
      for (const tile of tiles.children)
        if (tile instanceof HTMLElement)
          tile.setAttribute(
            'aria-pressed',
            String(tile.dataset.type === select.value)
          );
    },
  };
}

export function chartFieldGroup(title: string, ...fields: HTMLElement[]) {
  const group = document.createElement('fieldset');
  group.className = 'spreadsheet-chart-field-group';
  const legend = document.createElement('legend');
  legend.textContent = title;
  group.append(legend, ...fields);
  return Object.assign(group, { legend });
}

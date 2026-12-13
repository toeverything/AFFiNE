import { I18n } from '@affine/i18n';
import {
  ChartPanelIcon,
  DatabaseTableViewIcon,
  ExpandFullIcon,
  FilterIcon,
  MoreHorizontalIcon,
  SettingsPanelIcon,
} from '@blocksuite/icons/lit';
import { css, html, LitElement, nothing } from 'lit';
import { repeat } from 'lit/directives/repeat.js';

import { expandChart, interactiveChart } from './chart-interaction';
import type { ChartSnapshot } from './chart-model';

export type ChartDataCell = {
  value: string;
  type?: 'text' | 'date' | 'checkbox';
  choices?: { value: string; label: string }[];
  write?: (value: string) => boolean;
};

export type ChartDataView = {
  columns: string[];
  rows: { id: string; name: string; cells: ChartDataCell[] }[];
  add?: () => void;
};

export type ChartViewModel = {
  snapshot?: ChartSnapshot;
  readData: () => ChartDataView | undefined;
  referenceName: string;
  sourceName?: string;
  hasFilters?: boolean;
  settings?: (section?: 'filters') => void;
  extras?: () => void;
  insertInNote?: () => void | Promise<void>;
  move?: HTMLElement;
  remove?: HTMLElement;
};

const pageSize = 25;
const iconSize = { width: '16', height: '16' };

export class NotesChartView extends LitElement {
  static override properties = { chart: { attribute: false } };
  declare chart?: ChartViewModel;
  private tab: 'chart' | 'data' = 'chart';
  private page = 0;
  private inserting = false;
  private insertionError = '';
  private readonly hiddenGroups = new Set<string>();

  get hiddenCategories(): ReadonlySet<string> {
    return this.hiddenGroups;
  }

  static override styles = css`
    :host {
      display: flex;
      flex-direction: column;
      min-width: 0;
      min-height: 0;
      color: var(--affine-text-primary-color, #202124);
      font: 13px var(--affine-font-family, system-ui);
    }
    .controls {
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 6px;
      padding: 3px 4px;
      flex-wrap: wrap;
    }
    .tabs,
    .actions,
    .navigation {
      display: flex;
      align-items: center;
      gap: 5px;
    }
    .source {
      padding-inline: 8px;
      color: var(--affine-text-secondary-color, #666);
    }
    button {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      gap: 5px;
      padding: 5px 8px;
      border: 0;
      border-radius: 5px;
      background: transparent;
      color: inherit;
      font: inherit;
      white-space: nowrap;
      cursor: pointer;
    }
    button:hover:not(:disabled) {
      background: var(--affine-hover-color, #eaecef);
    }
    button:focus-visible {
      outline: 2px solid var(--affine-primary-color, #2168d4);
      outline-offset: 1px;
    }
    button:disabled {
      opacity: 0.45;
      cursor: default;
    }
    button[aria-selected='true'] {
      background: var(--affine-background-secondary-color, #edf2fb);
      color: var(--affine-primary-color, #2168d4);
      font-weight: 600;
    }
    .new-row {
      background: var(--affine-primary-color, #2168d4);
      color: #fff;
    }
    .new-row:hover:not(:disabled) {
      background: var(--affine-primary-color, #2168d4);
      filter: brightness(0.9);
    }
    .settings {
      background: var(--affine-background-secondary-color, #edf2fb);
      font-weight: 600;
    }
    .chart,
    .data {
      flex: 1;
      min-height: 0;
      min-width: 0;
    }
    .note-action {
      align-self: flex-start;
      margin: 2px 6px 5px;
      color: var(--affine-link-color, #2168d4);
    }
    .empty-action {
      display: grid;
      justify-items: center;
      align-content: center;
      gap: 8px;
      min-height: 120px;
      height: 100%;
      box-sizing: border-box;
      text-align: center;
      padding: 18px;
      color: var(--affine-text-secondary-color, #626a78);
    }
    .empty-action strong {
      color: var(--affine-text-primary-color, #202124);
    }
    .empty-action button {
      color: var(--affine-link-color, #2168d4);
    }
    .chart > svg {
      display: block;
      width: 100%;
      height: auto;
    }
    :host([canvas]) {
      container: canvas-chart / inline-size;
    }
    :host([canvas]) .controls {
      gap: 4px;
      padding: 2px;
    }
    :host([canvas]) .actions {
      gap: 2px;
    }
    :host([canvas]) .source {
      padding-inline: 2px;
      font-size: 12px;
    }
    @container canvas-chart (max-width: 580px) {
      .controls :is(.settings, [role='tab']) {
        padding: 5px 6px;
        gap: 0;
        font-size: 0;
      }
    }
    :host([floating]) .chart > svg {
      height: 100%;
    }
    .data {
      overflow: auto;
      padding: 0 4px 5px;
    }
    table {
      width: 100%;
      border-collapse: collapse;
    }
    :is(th, td) {
      border-bottom: 1px solid var(--affine-border-color, #d9dadd);
      padding: 5px 7px;
      text-align: start;
    }
    th {
      color: var(--affine-text-secondary-color, #626a78);
      font-weight: 500;
    }
    td > :is(input:not([type='checkbox']), select) {
      box-sizing: border-box;
      width: 100%;
      min-width: 48px;
      padding: 4px;
      border: 1px solid transparent;
      border-radius: 4px;
      background: transparent;
      color: inherit;
      font: inherit;
    }
    td > :is(input, select):focus {
      border-color: var(--affine-primary-color, #2168d4);
      outline: 0;
    }
    .navigation {
      justify-content: flex-end;
      padding-top: 6px;
    }
    .empty {
      margin: 20px 10px;
      text-align: center;
      color: var(--affine-text-secondary-color, #626a78);
    }
  `;

  private async insertInNote() {
    if (this.inserting || !this.chart?.insertInNote) return;
    this.inserting = true;
    this.insertionError = '';
    this.requestUpdate();
    try {
      await this.chart.insertInNote();
    } catch {
      this.insertionError = I18n['com.affine.spreadsheet.chart.page-error']();
    } finally {
      this.inserting = false;
      this.requestUpdate();
    }
  }

  private select(tab: 'chart' | 'data') {
    this.tab = tab;
    this.requestUpdate();
  }

  private tabKeys(event: KeyboardEvent) {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    const tab =
      event.key === 'Home'
        ? 'chart'
        : event.key === 'End'
          ? 'data'
          : this.tab === 'chart'
            ? 'data'
            : 'chart';
    this.select(tab);
    this.renderRoot.querySelector<HTMLElement>('#tab-' + tab)?.focus();
  }

  private updateValue(event: Event, cell: ChartDataCell) {
    const field = event.currentTarget as HTMLInputElement | HTMLSelectElement;
    const checkbox =
      field instanceof HTMLInputElement && field.type === 'checkbox';
    const value = checkbox ? String(field.checked) : field.value;
    if (!cell.write?.(value)) {
      if (checkbox) field.checked = cell.value === 'true';
      else field.value = cell.value;
    }
  }

  private renderCell(cell: ChartDataCell, label: string) {
    if (!cell.write) return cell.value;
    const change = (event: Event) => this.updateValue(event, cell);
    if (cell.choices)
      return html`<select aria-label=${label} @change=${change}>
        <option value="" ?selected=${!cell.value}></option>
        ${cell.choices.map(option => html`<option value=${option.value} ?selected=${option.value === cell.value}>${option.label}</option>`)}
      </select>`;
    if (cell.type === 'checkbox')
      return html`<input
        type="checkbox"
        aria-label=${label}
        .checked=${cell.value === 'true'}
        @change=${change}
      />`;
    return html`<input
      type=${cell.type ?? 'text'}
      aria-label=${label}
      .value=${cell.value}
      @change=${change}
      @keydown=${(event: KeyboardEvent) => {
        if (
          event.key === 'Enter' &&
          !event.isComposing &&
          event.currentTarget instanceof HTMLElement
        )
          event.currentTarget.blur();
      }}
    />`;
  }

  override render() {
    const chart = this.chart;
    if (!chart) return nothing;
    const data = this.tab === 'data' ? chart.readData() : undefined;
    const last = Math.max(
      0,
      Math.ceil((data?.rows.length ?? 0) / pageSize) - 1
    );
    const page = Math.min(this.page, last);
    const add = data?.add;
    return html`
      <div
        class="controls"
        @keydown=${(event: KeyboardEvent) => {
          if (event.key === 'Enter' || event.key === ' ')
            event.stopPropagation();
        }}
      >
        <div
          class="tabs"
          role="tablist"
          aria-label=${I18n['com.affine.spreadsheet.chart.views']()}
          @keydown=${this.tabKeys}
        >
          <button
            type="button"
            role="tab"
            id="tab-chart"
            title=${I18n['com.affine.spreadsheet.chart.name']()}
            tabindex=${this.tab === 'chart' ? 0 : -1}
            aria-selected=${this.tab === 'chart'}
            aria-controls="graph"
            @click=${() => this.select('chart')}
          >
            ${ChartPanelIcon(iconSize)}
            ${I18n['com.affine.spreadsheet.chart.name']()}
          </button>
          <button
            type="button"
            role="tab"
            id="tab-data"
            title=${I18n['com.affine.spreadsheet.chart.data']()}
            tabindex=${this.tab === 'data' ? 0 : -1}
            aria-selected=${this.tab === 'data'}
            aria-controls="graph"
            @click=${() => this.select('data')}
          >
            ${DatabaseTableViewIcon(iconSize)}
            ${I18n['com.affine.spreadsheet.chart.data']()}
          </button>
        </div>
        ${chart.sourceName ? html`<span class="source">${chart.sourceName}</span>` : nothing}
        <div class="actions">
          ${
            add
              ? html`<button
                  class="new-row"
                  type="button"
                  @click=${() => {
                    this.page = Math.floor((data?.rows.length ?? 0) / pageSize);
                    add();
                    this.requestUpdate();
                  }}
                >
                  ${I18n['com.affine.spreadsheet.chart.row']()}
                </button>`
              : nothing
          }
          ${chart.settings && chart.hasFilters !== false ? html`<button type="button" title=${I18n['com.affine.spreadsheet.chart.filters']()} aria-label=${I18n['com.affine.spreadsheet.chart.filter-title']()} @click=${() => chart.settings?.('filters')}>${FilterIcon(iconSize)}</button>` : nothing}
          ${
            chart.snapshot
              ? html`<button
                  type="button"
                  title=${I18n['com.affine.spreadsheet.chart.expand']()}
                  aria-label=${I18n['com.affine.spreadsheet.chart.expand']()}
                  @click=${() => {
                    if (chart.snapshot)
                      expandChart(
                        chart.snapshot,
                        this.hiddenGroups,
                        chart.referenceName
                      );
                  }}
                >
                  ${ExpandFullIcon(iconSize)}
                </button>`
              : nothing
          }
          ${chart.settings ? html`<button class="settings" type="button" title=${I18n['com.affine.spreadsheet.chart.settings-name']()} aria-label=${I18n['com.affine.spreadsheet.chart.settings-button']()} @click=${() => chart.settings?.()}>${SettingsPanelIcon(iconSize)} ${I18n['com.affine.spreadsheet.chart.settings']()}</button>` : nothing}
          ${chart.extras ? html`<button type="button" title=${I18n['com.affine.spreadsheet.chart.options']()} aria-label=${I18n['com.affine.spreadsheet.chart.options']()} @click=${chart.extras}>${MoreHorizontalIcon(iconSize)}</button>` : nothing}
          ${chart.move ?? nothing}${chart.remove ?? nothing}
        </div>
      </div>
      ${
        this.tab === 'chart'
          ? html`<div
              id="graph"
              role="tabpanel"
              aria-labelledby="tab-chart"
              class="chart"
            >
              ${
                chart.snapshot?.points.length
                  ? interactiveChart(
                      chart.snapshot,
                      this.hiddenGroups,
                      () => this.requestUpdate(),
                      chart.referenceName,
                      'theme'
                    )
                  : html`<div class="empty-action">
                      <strong
                        >${chart.snapshot?.title || I18n['com.affine.spreadsheet.chart.name']()}</strong
                      >
                      <span
                        >${chart.snapshot ? I18n['com.affine.spreadsheet.chart.empty']() : I18n['com.affine.spreadsheet.chart.choose-source-hint']()}</span
                      >
                      ${chart.snapshot ? html`<button type="button" @click=${() => this.select('data')}>${I18n['com.affine.spreadsheet.chart.show-data']()}</button>` : chart.extras ? html`<button type="button" @click=${chart.extras}>${I18n['com.affine.spreadsheet.chart.choose-source']()}</button>` : nothing}
                    </div>`
              }
            </div>`
          : html`<div
              id="graph"
              role="tabpanel"
              aria-labelledby="tab-data"
              class="data"
              @keydown=${(event: KeyboardEvent) => event.stopPropagation()}
            >
              ${
                data
                  ? html`<table>
                        <thead>
                          <tr>
                            <th scope="col">${chart.referenceName}</th>
                            ${data.columns.map(name => html`<th scope="col">${name}</th>`)}
                          </tr>
                        </thead>
                        <tbody>
                          ${repeat(
                            data.rows.slice(
                              page * pageSize,
                              (page + 1) * pageSize
                            ),
                            row => row.id,
                            row => html`<tr>
                              <th scope="row">${row.name}</th>
                              ${row.cells.map((cell, index) => html`<td>${this.renderCell(cell, `${data.columns[index]} · ${row.name}`)}</td>`)}
                            </tr>`
                          )}
                        </tbody>
                      </table>
                      ${
                        last
                          ? html`<div class="navigation">
                              <button
                                type="button"
                                ?disabled=${page === 0}
                                @click=${() => {
                                  this.page = page - 1;
                                  this.requestUpdate();
                                }}
                              >
                                ${I18n['com.affine.spreadsheet.previous']()}
                              </button>
                              <span>${page + 1} / ${last + 1}</span>
                              <button
                                type="button"
                                ?disabled=${page === last}
                                @click=${() => {
                                  this.page = page + 1;
                                  this.requestUpdate();
                                }}
                              >
                                ${I18n['com.affine.spreadsheet.next']()}
                              </button>
                            </div>`
                          : nothing
                      }`
                  : html`<p class="empty">
                      ${I18n['com.affine.spreadsheet.chart.empty-data']()}
                    </p>`
              }
            </div>`
      }
      ${
        chart.insertInNote
          ? html`<button
              type="button"
              class="note-action"
              title=${I18n['com.affine.spreadsheet.chart.add-to-page-hint']()}
              ?disabled=${this.inserting}
              @click=${this.insertInNote}
            >
              ${I18n['com.affine.spreadsheet.chart.add-to-page']()}
            </button>`
          : nothing
      }
      ${this.insertionError ? html`<span role="alert">${this.insertionError}</span>` : nothing}
    `;
  }
}

if (
  typeof customElements !== 'undefined' &&
  !customElements.get('affine-chart-view')
)
  customElements.define('affine-chart-view', NotesChartView);

declare global {
  interface HTMLElementTagNameMap {
    'affine-chart-view': NotesChartView;
  }
}

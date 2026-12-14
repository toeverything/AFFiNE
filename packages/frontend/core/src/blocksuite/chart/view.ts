import '../../components/spreadsheet/grid.css';
import '../../components/spreadsheet/chart-view';

import { getOrCreateI18n, I18n } from '@affine/i18n';
import { insertDatabaseBlockCommand } from '@blocksuite/affine/blocks/database';
import { EdgelessCRUDIdentifier } from '@blocksuite/affine/blocks/surface';
import {
  menu,
  popMenu,
  popupTargetFromElement,
} from '@blocksuite/affine/components/context-menu';
import {
  type ViewExtensionContext,
  ViewExtensionProvider,
} from '@blocksuite/affine/ext-loader';
import { watch } from '@blocksuite/affine/global/lit';
import {
  BlockComponent,
  BlockSelection,
  BlockViewExtension,
  FlavourExtension,
  isGfxBlockComponent,
  toGfxBlockComponent,
} from '@blocksuite/affine/std';
import { GfxViewInteractionExtension } from '@blocksuite/affine/std/gfx';
import type { Store } from '@blocksuite/affine/store';
import { QuickToolExtension } from '@blocksuite/affine/widgets/edgeless-toolbar';
import {
  SlashMenuConfigExtension,
  type SlashMenuContext,
  type SlashMenuItem,
} from '@blocksuite/affine/widgets/slash-menu';
import { ChartPanelIcon, DatabaseTableViewIcon } from '@blocksuite/icons/lit';
import { RANGE_SYNC_EXCLUDE_ATTR } from '@blocksuite/std/inline';
import { css, html } from 'lit';
import { literal } from 'lit/static-html.js';

import { isSheetCheckboxKey } from '../../components/spreadsheet/cell-checkbox';
import { sheetChartData } from '../../components/spreadsheet/chart-data-view';
import {
  chartButton,
  openChartExport,
} from '../../components/spreadsheet/chart-interaction';
import {
  chartsIn,
  type ChartSnapshot,
  chartSnapshot,
  type ChartType,
  chartTypes,
  createSheetChart,
} from '../../components/spreadsheet/chart-model';
import {
  ownChartData,
  type OwnChartOptions,
  ownChartSnapshot,
} from '../../components/spreadsheet/chart-own-data';
import { mountChartDialog } from '../../components/spreadsheet/chart-panel';
import { chartSourceNames } from '../../components/spreadsheet/chart-source-form';
import {
  calculateSheet,
  coordinates,
  sheetMap,
} from '../../components/spreadsheet/model';
import {
  chartBlockFlavour,
  type ChartBlockModel,
  type ChartBlockProps,
} from './model';
import {
  defaultChartProps,
  insertCanvasChart,
  revealCanvasChart,
} from './placement';
import { openTableChartDialog } from './table-dialog';
import {
  defaultTableChart,
  tableChartData,
  tableChartSnapshot,
} from './table-source';

const chartIcon = ChartPanelIcon();

function mapFor(store: Store) {
  return sheetMap({ doc: { yDoc: store.spaceDoc } });
}

function chartMode({
  sourceMode,
  tableChart,
  sheetChart,
  linkedChart,
}: ChartBlockProps) {
  // Earlier blocks predate sourceMode. Preserve the source they were using.
  if (sourceMode) return sourceMode;
  if (tableChart) return 'table';
  if (sheetChart || linkedChart) return 'sheet';
  return 'own';
}

function insertionAnchor({ std, model }: SlashMenuContext) {
  const { store } = std;
  if (store.readonly || !store.getModelById(model.id)) return;
  let anchor = model;
  let parent = store.getParent(anchor);
  while (parent && parent.flavour !== 'affine:note') {
    anchor = parent;
    parent = store.getParent(anchor);
  }
  return parent ? anchor : undefined;
}

function insertChart(context: SlashMenuContext, props: ChartBlockProps) {
  const anchor = insertionAnchor(context);
  if (!anchor) return;
  return context.std.store.addSiblingBlocks(
    anchor,
    [{ flavour: chartBlockFlavour, ...props }],
    'after'
  )[0];
}

class ChartBlock extends BlockComponent<ChartBlockModel> {
  static override styles = css`
    affine-chart-block {
      position: relative;
      display: block;
    }
    affine-chart-block > affine-chart-view {
      margin-block: 4px;
      padding: 6px;
      border: 1px solid var(--affine-border-color);
      border-radius: 8px;
      background: var(--affine-background-primary-color);
    }
    affine-edgeless-chart > affine-chart-view {
      width: 100%;
      height: 100%;
      box-sizing: border-box;
      overflow: hidden;
      padding: 6px;
      border-radius: 8px;
      background: var(--affine-background-primary-color);
      box-shadow: var(--affine-shadow-1, 0 2px 8px #0001);
    }
    /* Older canvas placements used a note as their outer frame. */
    affine-edgeless-note affine-chart-block:only-child > affine-chart-view {
      border: none;
      padding: 0;
      margin: 0;
      background: transparent;
    }
  `;

  override connectedCallback() {
    super.connectedCallback();
    const i18n = getOrCreateI18n();
    const refresh = () => this.requestUpdate();
    i18n.on('languageChanged', refresh);
    this.disposables.add(() => {
      i18n.off('languageChanged', refresh);
    });
    this.setAttribute(RANGE_SYNC_EXCLUDE_ATTR, 'true');
    this.contentEditable = 'false';
    if (!isGfxBlockComponent(this)) {
      this.addEventListener('click', this.selectChart, true);
      this.disposables.add(() =>
        this.removeEventListener('click', this.selectChart, true)
      );
    }
    this.disposables.add(() => {
      this.unsubscribe?.();
      this.observedMode = undefined;
      this.unsubscribe = undefined;
    });
  }

  private readonly selectChart = (event: MouseEvent) => {
    // Let the controls and editable cells keep their own focus and shortcuts.
    if (
      event
        .composedPath()
        .some(
          node =>
            node instanceof HTMLElement &&
            node.matches('button, input, select, textarea, .data')
        )
    ) {
      if (this.selected$.value) this.selection.clear(['block']);
      return;
    }
    if (!this.selected$.value) {
      this.rootComponent?.focus({ preventScroll: true });
      // Focusing the editor can restore the caret from before the chart dialog.
      // Otherwise the next selectionchange replaces the block with that text.
      const caret = this.ownerDocument.getSelection();
      if (caret?.anchorNode && this.host.contains(caret.anchorNode)) {
        caret.removeAllRanges();
      }
      if (!this.store.readonly) this.store.captureSync();
      this.selection.setGroup('note', [
        this.selection.create(BlockSelection, { blockId: this.blockId }),
      ]);
      // A second click on a point can open its details.
      event.stopPropagation();
    }
  };

  private observedMode?: ReturnType<typeof chartMode>;
  private unsubscribe?: () => void;

  // A chart can retain several saved configurations, but only its active
  // source should trigger a refresh. Detach the old listener on every switch.
  private observeSource(mode: ReturnType<typeof chartMode>) {
    if (this.observedMode === mode) return;
    this.unsubscribe?.();
    this.unsubscribe = undefined;
    this.observedMode = mode;
    if (mode === 'sheet') {
      const map = mapFor(this.store);
      // A formula in the selected range can depend on cells outside it.
      const update = (event: { keysChanged: Set<string> }) => {
        const key = this.model.props.sheetChart;
        if (
          (key && event.keysChanged.has(key)) ||
          [...event.keysChanged].some(
            key => coordinates(key) || isSheetCheckboxKey(key)
          )
        )
          this.requestUpdate();
      };
      map.observe(update);
      this.unsubscribe = () => map.unobserve(update);
    } else if (mode === 'table') {
      const doc = this.store.spaceDoc;
      const update = () => this.requestUpdate();
      doc.on('afterTransaction', update);
      this.unsubscribe = () => doc.off('afterTransaction', update);
    }
  }

  private readonly edit = (section?: 'filters') => {
    if (this.store.readonly) return;
    const mode = chartMode(this.model.props);
    if (mode === 'table' && this.model.props.tableChart)
      this.editTable(section);
    else this.editSources(mode === 'own' ? 'own' : 'sheet', section);
  };

  private canEdit() {
    return (
      !this.store.readonly &&
      this.store.getModelById(this.model.id) === this.model
    );
  }

  private editTable(section?: 'filters') {
    const { tableChart } = this.model.props;
    if (!this.canEdit() || !tableChart) return;
    openTableChartDialog(
      this.store,
      options => {
        if (!this.canEdit())
          throw new Error(I18n['com.affine.spreadsheet.chart.unavailable']());
        this.store.updateBlock(this.model, {
          tableChart: options,
          sourceMode: 'table',
        });
      },
      tableChart,
      undefined,
      undefined,
      section,
      mode => this.editSources(mode)
    );
  }

  private editSources(mode: 'own' | 'sheet', section?: 'filters') {
    if (!this.canEdit()) return;
    const { sheetChart, tableChart, ownChart, linkedChart } = this.model.props;
    const map = mapFor(this.store);
    let editingShared = false;
    mountChartDialog(map, [], true, {
      mode,
      own: ownChart,
      linked: () => {
        if (linkedChart || !sheetChart) return linkedChart ?? undefined;
        const shared = chartsIn(map).find(
          ({ key }) => key === sheetChart
        )?.chart;
        if (shared?.kind !== 'range') return;
        editingShared = true;
        return shared.options;
      },
      alternateTable: tableChart ? () => this.editTable() : undefined,
      save: source => {
        if (!this.canEdit())
          throw new Error(I18n['com.affine.spreadsheet.chart.unavailable']());
        // Update only the selected source. Keeping the inactive configuration
        // lets users switch back without losing their rows or ranges.
        this.store.transact(() => {
          if (source.mode === 'own') {
            this.store.updateBlock(this.model, {
              sourceMode: 'own',
              ownChart: source.options,
            });
          } else if (
            editingShared &&
            map.has(sheetChart) &&
            this.model.props.sheetChart === sheetChart
          ) {
            map.set(
              sheetChart,
              JSON.stringify({ kind: 'range', options: source.options })
            );
            this.store.updateBlock(this.model, { sourceMode: 'sheet' });
          } else {
            this.store.updateBlock(this.model, {
              sourceMode: 'sheet',
              linkedChart: source.options,
            });
          }
        });
      },
    }).show(
      undefined,
      undefined,
      tableChart && !ownChart && !linkedChart && !sheetChart
        ? tableChart.type
        : undefined,
      section
    );
  }

  private openOptions(snapshot: ChartSnapshot | undefined, type: ChartType) {
    const { store, model, std } = this;
    const dialog = document.createElement('dialog');
    dialog.className = 'spreadsheet-chart-dialog';
    dialog.setAttribute(
      'aria-label',
      I18n['com.affine.spreadsheet.chart.options']()
    );
    dialog.addEventListener('close', () => dialog.remove());
    const actions = document.createElement('div');
    actions.className = 'spreadsheet-chart-toolbar';
    const canEdit = () =>
      !store.readonly && store.getModelById(model.id) === model;
    const action = (label: string, run: () => void) =>
      chartButton(label, () => {
        dialog.close();
        run();
      });
    if (!store.readonly)
      actions.append(
        action(I18n['com.affine.spreadsheet.chart.reuse'](), () => {
          if (!canEdit()) return;
          mountChartDialog(
            mapFor(store),
            [
              {
                label: I18n['com.affine.spreadsheet.chart.name'](),
                place: sheetChart => {
                  if (!canEdit())
                    throw new Error(
                      I18n['com.affine.spreadsheet.chart.unavailable']()
                    );
                  store.updateBlock(model, {
                    sheetChart,
                    sourceMode: 'sheet',
                    linkedChart: null,
                  });
                },
              },
            ],
            true
          ).show(undefined, undefined, type);
        }),
        action(I18n['com.affine.spreadsheet.chart.choose-table'](), () => {
          if (!canEdit()) return;
          openTableChartDialog(
            store,
            tableChart => {
              if (!canEdit())
                throw new Error(
                  I18n['com.affine.spreadsheet.chart.unavailable']()
                );
              store.updateBlock(model, { sourceMode: 'table', tableChart });
            },
            model.props.tableChart ?? undefined,
            type
          );
        })
      );
    if (insertionAnchor({ std, model }))
      actions.append(
        action(I18n['com.affine.spreadsheet.chart.new-database'](), () => {
          if (!canEdit()) return;
          const tableChart = newChartDatabase({ std, model }, type);
          if (tableChart)
            store.updateBlock(model, { sourceMode: 'table', tableChart });
        })
      );
    if (snapshot)
      actions.append(
        action(I18n['com.affine.spreadsheet.chart.export'](), () => {
          const view = this.renderRoot.querySelector('affine-chart-view');
          openChartExport(snapshot, view?.hiddenCategories);
        })
      );
    if (!store.readonly)
      actions.append(
        action(I18n['com.affine.spreadsheet.chart.delete'](), () => {
          if (!canEdit()) return;
          store.captureSync();
          if (isGfxBlockComponent(this)) {
            std.get(EdgelessCRUDIdentifier).deleteElements([model]);
            this.gfx.selection.clear();
          } else {
            store.deleteBlock(model);
            std.selection.clear(['block']);
          }
        })
      );
    actions.append(
      chartButton(I18n['com.affine.spreadsheet.close'](), () => dialog.close())
    );
    dialog.append(actions);
    document.body.append(dialog);
    dialog.showModal();
  }

  private readonly updateOwnChart = (
    change: (chart: OwnChartOptions) => OwnChartOptions
  ) => {
    // Re-read the block on commit. Another editor may have switched sources.
    const props = this.model.props;
    if (!this.canEdit() || !props.ownChart || chartMode(props) !== 'own') {
      return false;
    }
    this.store.updateBlock(this.model, { ownChart: change(props.ownChart) });
    return true;
  };

  override renderBlock() {
    const { sheetChart, tableChart, ownChart, linkedChart } = this.model.props;
    const mode = chartMode(this.model.props);
    this.observeSource(mode);
    const map = mode === 'sheet' ? mapFor(this.store) : undefined;
    const shared =
      map && sheetChart && !linkedChart
        ? chartsIn(map).find(({ key }) => key === sheetChart)?.chart
        : undefined;
    const chart = linkedChart
      ? { kind: 'range' as const, options: linkedChart }
      : shared;
    let snapshot: ChartSnapshot | undefined;
    if (mode === 'own' && ownChart) {
      snapshot = ownChartSnapshot(ownChart);
    } else if (mode === 'table' && tableChart) {
      snapshot = tableChartSnapshot(this.store, tableChart);
    } else if (map && chart) {
      snapshot = chartSnapshot(chart, calculateSheet(map));
    }

    // Build editable rows only when the Data tab is open.
    const readData = () => {
      if (mode === 'own' && ownChart) {
        return ownChartData(
          ownChart,
          this.store.readonly ? undefined : this.updateOwnChart
        );
      }
      if (mode === 'table' && tableChart) {
        return tableChartData(this.store, tableChart);
      }
      if (!map || !chart) return;
      return sheetChartData(
        map,
        linkedChart ? undefined : sheetChart,
        chart,
        this.store.readonly,
        () => this.canEdit() && chartMode(this.model.props) === 'sheet'
      );
    };

    const floating = isGfxBlockComponent(this);
    return html`<affine-chart-view
        ?floating=${floating}
        ?canvas=${floating}
        contenteditable="false"
        .chart=${{
          snapshot,
          hasFilters: mode !== 'own',
          sourceName:
            mode === 'sheet' && chart?.kind === 'snapshot'
              ? I18n['com.affine.spreadsheet.chart.imported']()
              : chartSourceNames[mode],
          referenceName:
            mode === 'sheet'
              ? I18n['com.affine.spreadsheet.cell']()
              : I18n['com.affine.spreadsheet.row'](),
          readData,
          settings:
            !this.store.readonly &&
            (!shared || shared.kind === 'range' || linkedChart)
              ? this.edit
              : undefined,
          extras: () => this.openOptions(snapshot, snapshot?.type ?? 'bar'),
        }}
      ></affine-chart-view>
      ${floating ? null : html`<affine-block-selection .selected=${watch(this.selected$)}></affine-block-selection>`}`;
  }
}

class EdgelessChartBlock extends toGfxBlockComponent(ChartBlock) {}

const chartInteraction = GfxViewInteractionExtension(chartBlockFlavour, {
  resizeConstraint: { minWidth: 300, minHeight: 200, lockRatio: false },
  handleRotate: () => ({
    beforeRotate(context) {
      context.set({ rotatable: false });
    },
  }),
});

function insertSheetChart(context: SlashMenuContext, type: ChartType = 'bar') {
  const { store } = context.std;
  if (!insertionAnchor(context)) return;
  store.transact(() =>
    insertChart(context, {
      sheetChart: createSheetChart(mapFor(store), type),
      tableChart: null,
    })
  );
}

function newChartDatabase(context: SlashMenuContext, type: ChartType) {
  const anchor = insertionAnchor(context);
  if (!anchor) return;
  const [, result] = context.std.command.exec(insertDatabaseBlockCommand, {
    selectedModels: [anchor],
    viewType: 'table',
  });
  return result.insertedDatabaseBlockId
    ? defaultTableChart(context.std.store, type, result.insertedDatabaseBlockId)
    : undefined;
}

function insertTableChart(
  context: SlashMenuContext,
  type: ChartType = 'bar',
  createDatabase = false
) {
  const { store } = context.std;
  if (!insertionAnchor(context)) return;
  store.transact(() => {
    const tableChart =
      defaultTableChart(store, type) ??
      (createDatabase ? newChartDatabase(context, type) : undefined);
    if (tableChart) insertChart(context, { sheetChart: '', tableChart });
    else insertSheetChart(context, type);
  });
}

const slash = SlashMenuConfigExtension('affine-chart', {
  items: context =>
    !insertionAnchor(context)
      ? []
      : [
          {
            name: I18n['com.affine.spreadsheet.chart.name'](),
            icon: chartIcon,
            description: I18n['com.affine.spreadsheet.chart.insert-page'](),
            searchAlias: ['graph', 'chart'],
            group: '7_Database@8',
            action: context => {
              const { store } = context.std;
              store.transact(() => insertChart(context, defaultChartProps()));
            },
          },
          {
            name: I18n['com.affine.spreadsheet.chart.from-sheet'](),
            icon: chartIcon,
            description:
              I18n['com.affine.spreadsheet.chart.from-sheet-description'](),
            searchAlias: ['graph', 'chart', 'spreadsheet'],
            group: '7_Database@9',
            action: context => insertSheetChart(context),
          },
          {
            name: I18n['com.affine.spreadsheet.chart.from-table'](),
            icon: chartIcon,
            description:
              I18n['com.affine.spreadsheet.chart.from-table-description'](),
            searchAlias: ['graph', 'chart', 'database'],
            group: '7_Database@10',
            action: context => insertTableChart(context, 'bar', true),
          },
          {
            name: I18n['com.affine.spreadsheet.chart.types'](),
            icon: chartIcon,
            group: '7_Database@11',
            subMenu: (Object.entries(chartTypes) as [ChartType, string][]).map(
              ([type, label]): SlashMenuItem => ({
                name: label,
                icon: chartIcon,
                searchAlias: ['graphique', 'chart', type],
                action: context =>
                  insertChart(context, defaultChartProps(type)),
              })
            ),
          },
        ],
});

const canvasChart = QuickToolExtension('affine-chart', ({ block }) => {
  const insert = (props: () => ChartBlockProps) => {
    const { store } = block;
    if (store.readonly || !block.isConnected || !store.root) return;
    let note: string | undefined;
    store.captureSync();
    store.transact(() => {
      note = insertCanvasChart(store, props(), block.std);
    });
    if (note) revealCanvasChart(block.std, note);
  };
  const items = [
    menu.action({
      name: I18n['com.affine.spreadsheet.chart.standalone'](),
      prefix: chartIcon,
      select: () => insert(() => defaultChartProps()),
    }),
    menu.action({
      name: I18n['com.affine.spreadsheet.chart.from-sheet'](),
      prefix: chartIcon,
      select: () =>
        insert(() => ({
          sheetChart: createSheetChart(mapFor(block.store)),
          tableChart: null,
        })),
    }),
    menu.action({
      name: I18n['com.affine.spreadsheet.chart.from-table'](),
      prefix: DatabaseTableViewIcon(),
      select: () =>
        openTableChartDialog(block.store, tableChart =>
          insert(() => ({ sheetChart: '', tableChart }))
        ),
    }),
  ];
  const open = (event: Event) => {
    if (event.currentTarget instanceof HTMLElement)
      popMenu(popupTargetFromElement(event.currentTarget), {
        options: { items },
        placement: 'top',
      });
  };
  return {
    enable: !block.store.readonly,
    priority: 10,
    content: html`<edgeless-tool-icon-button
      class="spreadsheet-canvas-insert-chart"
      tabindex="0"
      aria-label=${I18n['com.affine.spreadsheet.chart.insert']()}
      .iconContainerPadding=${6}
      .tooltip=${I18n['com.affine.spreadsheet.chart.insert']()}
      .tooltipOffset=${17}
      @click=${open}
      @keydown=${(event: KeyboardEvent) => {
        if (event.key === 'Enter' || event.key === ' ') {
          event.preventDefault();
          open(event);
        }
      }}
      >${chartIcon}</edgeless-tool-icon-button
    >`,
    menu: menu.subMenu({
      name: I18n['com.affine.spreadsheet.chart.insert'](),
      prefix: chartIcon,
      options: { items },
    }),
  };
});

export class ChartViewExtension extends ViewExtensionProvider {
  override name = 'affine-chart-view';

  override effect() {
    super.effect();
    customElements.define('affine-chart-block', ChartBlock);
    customElements.define('affine-edgeless-chart', EdgelessChartBlock);
  }

  override setup(context: ViewExtensionContext) {
    super.setup(context);
    context.register([
      slash,
      FlavourExtension(chartBlockFlavour),
      BlockViewExtension(chartBlockFlavour, model =>
        model.store.getParent(model.id)?.flavour === 'affine:surface'
          ? literal`affine-edgeless-chart`
          : literal`affine-chart-block`
      ),
    ]);
    if (this.isEdgeless(context.scope))
      context.register([canvasChart, chartInteraction]);
  }
}

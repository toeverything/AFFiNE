import { I18n } from '@affine/i18n';
import { TableDataManager } from '@blocksuite/affine/blocks/table';
import type { NoteBlockModel, TableBlockModel } from '@blocksuite/affine/model';
import { type Store, Text } from '@blocksuite/affine/store';

import { placeChart } from '../../components/spreadsheet/canvas-charts';
import { createSheetChart } from '../../components/spreadsheet/chart-model';
import { importSpreadsheetCsv } from '../../components/spreadsheet/csv';
import { sheetMap } from '../../components/spreadsheet/model';
import type { DocCreateOptions } from '../../modules/doc/types';
import { chartBlockFlavour } from './model';
import { defaultTableChart } from './table-source';

export const chartExampleMarker = 'tutorial:charts';
export const chartExampleTitle = () =>
  I18n['com.affine.spreadsheet.example.title']();

function paragraph(store: Store, parent: string, value: string, type = 'text') {
  const text = new Text(
    value
      .split('**')
      .map((insert, index) =>
        index % 2 ? { insert, attributes: { bold: true } } : { insert }
      )
  );
  store.addBlock('affine:paragraph', { type, text }, parent);
}

function addOrdersTable(store: Store, note: string) {
  const id = store.addBlock('affine:table', {}, note);
  const table = store.getModelById(id) as TableBlockModel;
  const manager = new TableDataManager(table);
  manager.addNColumn(2);
  const orders = [
    [
      I18n['com.affine.spreadsheet.example.channel'](),
      I18n['com.affine.spreadsheet.example.orders'](),
    ],
    [I18n['com.affine.spreadsheet.example.store'](), '9'],
    [I18n['com.affine.spreadsheet.example.online'](), '6'],
    [I18n['com.affine.spreadsheet.example.market'](), '3'],
  ];
  orders.forEach((values, index) => {
    const row = manager.addRow(index - 1);
    manager.columns$.value.forEach(({ columnId }, column) => {
      table.props.cells[`${row}:${columnId}`].text.insert(values[column], 0);
    });
  });
  const options = defaultTableChart(store, 'donut', id);
  if (!options)
    throw new Error(I18n['com.affine.spreadsheet.example.table-error']());
  store.addBlock(
    chartBlockFlavour,
    {
      tableChart: {
        ...options,
        title: I18n['com.affine.spreadsheet.example.orders-by-channel'](),
        style: { palette: 'colorful', labels: 'value', legend: true },
      },
    },
    note
  );
}

export function chartExampleOptions(): DocCreateOptions {
  return {
    title: chartExampleTitle(),
    primaryMode: 'page',
    docProps: {
      paragraph: {
        type: 'h2',
        text: new Text(I18n['com.affine.spreadsheet.example.sheet-title']()),
      },
      onStoreLoad(store, { noteId }) {
        const note = store.getModelById(noteId) as NoteBlockModel;
        store.updateBlock(note, { xywh: '[0,0,500,420]' });
        const map = sheetMap({ doc: { yDoc: store.spaceDoc } });
        map.set(chartExampleMarker, '1');
        importSpreadsheetCsv(
          map,
          I18n['com.affine.spreadsheet.example.sales-data']()
        );
        const key = createSheetChart(map);
        placeChart(map, key, 'sheet', [192, 326], 360, 248);
        paragraph(store, noteId, I18n['com.affine.spreadsheet.example.edit']());
        store.addBlock(chartBlockFlavour, { sheetChart: key }, noteId);
        paragraph(
          store,
          noteId,
          I18n['com.affine.spreadsheet.example.style']()
        );

        const page = store.root;
        if (!page)
          throw new Error(I18n['com.affine.spreadsheet.example.page-error']());
        const orders = store.addBlock(
          'affine:note',
          { xywh: '[536,0,500,580]', index: 'a1' },
          page
        );
        paragraph(
          store,
          orders,
          I18n['com.affine.spreadsheet.example.table-title'](),
          'h2'
        );
        paragraph(
          store,
          orders,
          I18n['com.affine.spreadsheet.example.table-edit']()
        );
        addOrdersTable(store, orders);
        paragraph(
          store,
          orders,
          I18n['com.affine.spreadsheet.example.table-setup']()
        );

        const guide = store.addBlock(
          'affine:note',
          { xywh: '[0,960,1036,380]', index: 'a2' },
          page
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.import-title'](),
          'h2'
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.import-paste']()
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.import-file']()
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.canvas-title'](),
          'h2'
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.canvas-edit']()
        );
        paragraph(
          store,
          guide,
          I18n['com.affine.spreadsheet.example.canvas-insert']()
        );
        paragraph(store, guide, I18n['com.affine.spreadsheet.example.reuse']());
      },
    },
  };
}
